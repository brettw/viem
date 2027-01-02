use viem_core::ffi::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

/// Exercise the sole input route even when a test has no clipboard or host.
/// The effect-aware tests below inspect the batches instead of discarding them.
fn discard_test_effects(status: ViemStatus, effects: ViemEffectBatchHandle) -> ViemStatus {
    if effects != 0 {
        assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok);
    }
    status
}

unsafe fn test_send_key(
    core: ViemCoreHandle,
    view: ViemViewId,
    input: *const ViemKeyInput,
    outcome: *mut ViemCoreOutcome,
) -> ViemStatus {
    let mut effects = 0;
    let status = unsafe {
        viem_core_view_send_key_with_host_context(
            core,
            view,
            input,
            &ViemCommandTurnContext::default(),
            outcome,
            &mut effects,
        )
    };
    discard_test_effects(status, effects)
}

unsafe fn test_send_text(
    core: ViemCoreHandle,
    view: ViemViewId,
    text: *const u8,
    length: u64,
    outcome: *mut ViemCoreOutcome,
) -> ViemStatus {
    let mut effects = 0;
    let status = unsafe {
        viem_core_view_send_text_with_host_context(
            core,
            view,
            text,
            length,
            &ViemCommandTurnContext::default(),
            outcome,
            &mut effects,
        )
    };
    discard_test_effects(status, effects)
}

unsafe fn test_set_encoding(
    core: ViemCoreHandle,
    view: ViemViewId,
    request: *const ViemSetEncoding,
    outcome: *mut ViemCoreOutcome,
) -> ViemStatus {
    let mut effects = 0;
    let status = unsafe {
        viem_core_view_set_encoding_with_effects(core, view, request, outcome, &mut effects)
    };
    discard_test_effects(status, effects)
}

const FAKE_FONT: &[u8] = b"FFI Fake Sans";

struct FakeResponseStorage {
    _carets: Vec<Vec<ViemClusterCaretStop>>,
    clusters: Vec<ViemShapedCluster>,
    visual_order: Vec<u64>,
}

struct FakeProviderContext {
    core: ViemCoreHandle,
    metrics_generation: u64,
    metrics_calls: AtomicUsize,
    expected_environment: u64,
    expected_owner: u64,
    shape_calls: usize,
    shaped_bytes: usize,
    minimum_request_start: u64,
    maximum_request_end: u64,
    fail_next: Option<ViemStatus>,
    repeat_failure: bool,
    saw_complete_request: bool,
    saw_crossing_cluster_tail: bool,
    last_requested_scale: f32,
    reentrant_status: u32,
    responses: Vec<FakeResponseStorage>,
}

impl FakeProviderContext {
    fn new(core: ViemCoreHandle) -> Self {
        Self {
            core,
            metrics_generation: 1,
            metrics_calls: AtomicUsize::new(0),
            expected_environment: 0xa11c_e001,
            expected_owner: 0xf00d,
            shape_calls: 0,
            shaped_bytes: 0,
            minimum_request_start: u64::MAX,
            maximum_request_end: 0,
            fail_next: None,
            repeat_failure: false,
            saw_complete_request: false,
            saw_crossing_cluster_tail: false,
            last_requested_scale: 0.0,
            reentrant_status: u32::MAX,
            responses: Vec::new(),
        }
    }
}

#[derive(Default)]
struct CallbackGateState {
    entered: bool,
    released: bool,
}

#[derive(Default)]
struct CallbackGate {
    state: Mutex<CallbackGateState>,
    changed: Condvar,
}

impl CallbackGate {
    fn enter_and_wait_for_release(&self) {
        let mut state = self.state.lock().unwrap();
        state.entered = true;
        self.changed.notify_all();
        while !state.released {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn wait_until_entered(&self) {
        let state = self.state.lock().unwrap();
        let (state, timeout) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(5), |state| !state.entered)
            .unwrap();
        assert!(
            state.entered,
            "provider callback did not start before the test timeout ({timeout:?})"
        );
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.released = true;
        self.changed.notify_all();
    }
}

struct BlockingProviderContext {
    provider: FakeProviderContext,
    gate: Arc<CallbackGate>,
}

unsafe extern "C" fn fake_metrics_generation(context: *mut c_void) -> u64 {
    // SAFETY: Tests keep the boxed context alive until after view removal.
    let context = unsafe { &*context.cast::<FakeProviderContext>() };
    context.metrics_calls.fetch_add(1, Ordering::Relaxed);
    context.metrics_generation
}

unsafe extern "C" fn blocking_metrics_generation(context: *mut c_void) -> u64 {
    // SAFETY: The lifetime test retains this context until core destruction
    // succeeds, and a busy destroy explicitly does not end its lifetime.
    unsafe {
        (*(context as *mut BlockingProviderContext))
            .provider
            .metrics_generation
    }
}

fn response_storage(request: &ViemShapeRequest) -> Option<FakeResponseStorage> {
    fn owned_utf8(value: ViemUtf8Slice) -> Option<String> {
        if value.length > usize::MAX as u64 || (value.length != 0 && value.data.is_null()) {
            return None;
        }
        // SAFETY: The core callback contract supplies this readable request
        // slice for the complete synchronous callback; the test immediately
        // copies it into owned storage.
        let bytes = unsafe { std::slice::from_raw_parts(value.data, value.length as usize) };
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    let context_before = owned_utf8(request.context_before)?;
    let text = owned_utf8(request.text)?;
    let context_after = owned_utf8(request.context_after)?;
    if request.text_end.checked_sub(request.text_start)? != text.len() as u64 {
        return None;
    }
    let context_start = request
        .text_start
        .checked_sub(context_before.len() as u64)?;
    let shaping_capacity = context_before
        .len()
        .checked_add(text.len())?
        .checked_add(context_after.len())?;
    let mut shaping_text = String::with_capacity(shaping_capacity);
    shaping_text.push_str(&context_before);
    shaping_text.push_str(&text);
    shaping_text.push_str(&context_after);
    let graphemes: Vec<_> = shaping_text.grapheme_indices(true).collect();
    let metrics = ViemTextMetrics {
        cap_height: 0.0,
        ascent: 10.0,
        descent: 3.0,
        leading: 1.0,
    };
    let mut carets = Vec::new();
    let mut cluster_ranges = Vec::new();
    let mut grapheme_index = 0;
    while grapheme_index < graphemes.len() {
        let local_start = graphemes[grapheme_index].0;
        let mut grapheme_count = 1;
        for candidate in [3, 2] {
            if grapheme_index + candidate <= graphemes.len() {
                let candidate_end = if grapheme_index + candidate == graphemes.len() {
                    shaping_text.len()
                } else {
                    graphemes[grapheme_index + candidate].0
                };
                if matches!(
                    &shaping_text[local_start..candidate_end],
                    "fi" | "fl" | "ffi" | "ffl"
                ) {
                    grapheme_count = candidate;
                    break;
                }
            }
        }
        let local_end = if grapheme_index + grapheme_count == graphemes.len() {
            shaping_text.len()
        } else {
            graphemes[grapheme_index + grapheme_count].0
        };
        let text_start = context_start.checked_add(local_start as u64)?;
        let text_end = context_start.checked_add(local_end as u64)?;
        if request.text_start <= text_start && text_start < request.text_end {
            let advance = 8.0 * grapheme_count as f32;
            carets.push(vec![
                ViemClusterCaretStop {
                    text_offset: text_start,
                    inline_offset: 0.0,
                    affinity: VIEM_BOUNDARY_AFFINITY_DOWNSTREAM,
                },
                ViemClusterCaretStop {
                    text_offset: text_end,
                    inline_offset: advance,
                    affinity: VIEM_BOUNDARY_AFFINITY_UPSTREAM,
                },
            ]);
            cluster_ranges.push((text_start, text_end, advance));
        }
        grapheme_index += grapheme_count;
    }
    let clusters = cluster_ranges
        .iter()
        .zip(&carets)
        .enumerate()
        .map(
            |(index, ((text_start, text_end, advance), carets))| ViemShapedCluster {
                text_start: *text_start,
                text_end: *text_end,
                advance: *advance,
                metrics,
                typographic_bounds: ViemShapedBounds {
                    x: 0.0,
                    y: -10.0,
                    width: *advance,
                    height: 13.0,
                },
                ink_bounds: ViemShapedBounds {
                    x: 0.0,
                    y: -10.0,
                    width: *advance,
                    height: 13.0,
                },
                bidi_level: 0,
                has_render_run: u32::from(request.purpose == VIEM_SHAPE_PURPOSE_METRICS_AND_RENDER_DATA),
                fallback_font: ViemUtf8Slice {
                    data: FAKE_FONT.as_ptr(),
                    length: FAKE_FONT.len() as u64,
                },
                caret_stops: carets.as_ptr(),
                caret_stop_count: carets.len() as u64,
                render_run: ViemRenderRunHandle {
                    owner: request.render_run_owner,
                    identifier: *text_start + index as u64 + 1,
                    metrics_generation: request.metrics_generation,
                    threading: request.render_run_threading,
                },
            },
        )
        .collect::<Vec<_>>();
    let visual_order = (0..clusters.len() as u64).collect();
    Some(FakeResponseStorage {
        _carets: carets,
        clusters,
        visual_order,
    })
}

unsafe extern "C" fn fake_shape_batch(
    context: *mut c_void,
    requests: *const ViemShapeRequest,
    request_count: u64,
    responses: *mut ViemShapeResponse,
    response_capacity: u64,
) -> u32 {
    if context.is_null()
        || request_count != response_capacity
        || request_count > usize::MAX as u64
        || (request_count != 0 && (requests.is_null() || responses.is_null()))
    {
        return ViemStatus::InvalidArgument as u32;
    }
    // SAFETY: Core supplies equal readable/writable arrays for the duration of
    // this synchronous callback, and the test owns the context.
    let context = unsafe { &mut *(context as *mut FakeProviderContext) };
    let requests = if request_count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(requests, request_count as usize) }
    };
    let responses = if response_capacity == 0 {
        &mut []
    } else {
        unsafe { std::slice::from_raw_parts_mut(responses, response_capacity as usize) }
    };
    context.shape_calls += 1;
    if let Some(status) = context.fail_next.take() {
        if context.repeat_failure { context.fail_next = Some(status); context.repeat_failure = false; }
        return status as u32;
    }
    let mut revision = u64::MAX;
    // A same-core call must acquire the registry immediately and report Busy;
    // deadlock here would prove the callback was made under the registry lock.
    context.reentrant_status = unsafe { viem_core_revision(context.core, &mut revision) } as u32;
    context.responses.clear();
    for request in requests {
        context.last_requested_scale = request.scale;
        context.shaped_bytes = context
            .shaped_bytes
            .saturating_add(request.text.length as usize)
            .saturating_add(request.context_before.length as usize)
            .saturating_add(request.context_after.length as usize);
        context.minimum_request_start = context.minimum_request_start.min(request.text_start);
        context.maximum_request_end = context.maximum_request_end.max(request.text_end);
        let style_is_complete = request.default_style.font_family_count > 0
            && !request.default_style.font_families.is_null()
            && request.default_style.size > 0.0;
        context.saw_complete_request |= request.measurement_environment_id == context.expected_environment
            && request.metrics_generation == context.metrics_generation
            && request.purpose == VIEM_SHAPE_PURPOSE_METRICS_AND_RENDER_DATA
            && request.has_render_run_policy == 1
            && request.render_run_owner == context.expected_owner
            && request.render_run_threading == VIEM_RENDER_THREADING_ANY
            && request.paragraph_base_direction == VIEM_TEXT_DIRECTION_LEFT_TO_RIGHT
            && style_is_complete;
        let Some(storage) = response_storage(request) else {
            return ViemStatus::ProviderFailure as u32;
        };
        context.saw_crossing_cluster_tail |= storage
            .clusters
            .iter()
            .any(|cluster| cluster.text_end > request.text_end);
        context.responses.push(storage);
    }
    for ((request, storage), output) in requests
        .iter()
        .zip(&context.responses)
        .zip(responses.iter_mut())
    {
        *output = ViemShapeResponse {
            default_font_is_monospaced: 0,
            document_id: request.document_id,
            document_revision: request.document_revision,
            measurement_environment_id: request.measurement_environment_id,
            metrics_generation: request.metrics_generation,
            text_start: request.text_start,
            text_end: request.text_end,
            clusters: if storage.clusters.is_empty() {
                ptr::null()
            } else {
                storage.clusters.as_ptr()
            },
            cluster_count: storage.clusters.len() as u64,
            visual_order: if storage.visual_order.is_empty() {
                ptr::null()
            } else {
                storage.visual_order.as_ptr()
            },
            visual_order_count: storage.visual_order.len() as u64,
            default_metrics: ViemTextMetrics {
                cap_height: 0.0,
                ascent: 10.0,
                descent: 3.0,
                leading: 1.0,
            },
            diagnostics: ptr::null(),
            diagnostic_count: 0,
        };
    }
    ViemStatus::Ok as u32
}

unsafe extern "C" fn blocking_shape_batch(
    context: *mut c_void,
    requests: *const ViemShapeRequest,
    request_count: u64,
    responses: *mut ViemShapeResponse,
    response_capacity: u64,
) -> u32 {
    if context.is_null() {
        return ViemStatus::InvalidArgument as u32;
    }
    // SAFETY: The test retains the boxed context through the callback and
    // through the later successful destroy. The main thread accesses only its
    // separately owned Arc gate while this mutable reference is live.
    let context = unsafe { &mut *(context as *mut BlockingProviderContext) };
    context.gate.enter_and_wait_for_release();
    // SAFETY: Delegate with the live embedded provider context and the exact
    // pointer/count pairs supplied by core for this synchronous callback.
    unsafe {
        fake_shape_batch(
            (&mut context.provider as *mut FakeProviderContext).cast(),
            requests,
            request_count,
            responses,
            response_capacity,
        )
    }
}

unsafe extern "C" fn malformed_shape_batch(
    _context: *mut c_void,
    requests: *const ViemShapeRequest,
    request_count: u64,
    responses: *mut ViemShapeResponse,
    response_capacity: u64,
) -> u32 {
    if request_count != response_capacity
        || request_count > usize::MAX as u64
        || (request_count != 0 && (requests.is_null() || responses.is_null()))
    {
        return ViemStatus::InvalidArgument as u32;
    }
    let requests = if request_count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(requests, request_count as usize) }
    };
    let responses = if response_capacity == 0 {
        &mut []
    } else {
        unsafe { std::slice::from_raw_parts_mut(responses, response_capacity as usize) }
    };
    for (request, response) in requests.iter().zip(responses) {
        *response = ViemShapeResponse {
            document_id: request.document_id,
            document_revision: request.document_revision,
            measurement_environment_id: request.measurement_environment_id,
            metrics_generation: request.metrics_generation,
            text_start: request.text_start,
            text_end: request.text_end,
            clusters: ptr::null(),
            cluster_count: 1,
            default_metrics: ViemTextMetrics {
                cap_height: 0.0,
                ascent: 10.0,
                descent: 3.0,
                leading: 1.0,
            },
            ..ViemShapeResponse::default()
        };
    }
    ViemStatus::Ok as u32
}

unsafe extern "C" fn unstable_context_shape_batch(
    _context: *mut c_void,
    _requests: *const ViemShapeRequest,
    _request_count: u64,
    _responses: *mut ViemShapeResponse,
    _response_capacity: u64,
) -> u32 {
    ViemStatus::UnstableShapingContext as u32
}

unsafe extern "C" fn fake_retain_render_runs(
    _context: *mut c_void, _handles: *const ViemRenderRunHandle, _count: u64,
) -> *mut c_void { ptr::NonNull::<u8>::dangling().as_ptr().cast() }
unsafe extern "C" fn fake_release_render_runs(_lease: *mut c_void) {}

fn provider(
    context: *mut c_void,
    shape_batch: ViemShapeBatchCallback,
) -> ViemTextMeasurementProvider {
    ViemTextMeasurementProvider {
        abi_version: VIEM_TEXT_MEASUREMENT_PROVIDER_ABI_VERSION,
        context,
        measurement_environment_id: 0xa11c_e001,
        threading: VIEM_PROVIDER_THREADING_ANY_WORKER,
        has_render_run_policy: 1,
        render_run_owner: 0xf00d,
        render_run_threading: VIEM_RENDER_THREADING_ANY,
        metrics_generation: Some(fake_metrics_generation),
        shape_batch: Some(shape_batch),
        retain_render_runs: Some(fake_retain_render_runs),
        release_render_runs: Some(fake_release_render_runs),
    }
}

struct TestCore {
    handle: ViemCoreHandle,
    revision: u64,
}

impl Drop for TestCore {
    fn drop(&mut self) {
        if self.handle != 0 {
            let _ = viem_core_destroy(self.handle);
        }
    }
}

fn create_core(source: &[u8], options: ViemDocumentOptions) -> TestCore {
    let mut handle = 0;
    let mut revision = u64::MAX;
    let status = unsafe {
        viem_core_create(
            source.as_ptr(),
            source.len() as u64,
            &options,
            &mut handle,
            &mut revision,
        )
    };
    assert_eq!(status, ViemStatus::Ok);
    assert_ne!(handle, 0);
    TestCore { handle, revision }
}

#[test]
fn stylesheet_identity_matches_export_without_changing_document() {
    let core = create_core(b"# Heading\nbody", ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() });
    let before = document_state(&core);
    let mut identity = ViemStyleSheetIdentity::default();
    let mut info = ViemStyleSheetInfo::default();
    assert_eq!(unsafe { viem_core_style_sheet_identity(core.handle, &mut identity) }, ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_style_sheet_info(core.handle, 0, &mut info) }, ViemStatus::Ok);
    assert_eq!(identity.document_id, info.identity.document_id);
    assert_eq!(identity.document_revision, info.identity.document_revision);
    assert_eq!(identity.style_sheet_revision, info.identity.style_sheet_revision);
    assert_eq!(document_state(&core).document_revision, before.document_revision);
    assert_eq!(unsafe { viem_core_style_sheet_identity(core.handle, ptr::null_mut()) }, ViemStatus::NullPointer);
    assert_eq!(unsafe { viem_core_style_sheet_identity(u64::MAX, &mut identity) }, ViemStatus::InvalidHandle);
    assert_eq!(identity.document_id, 0);
    assert_eq!(unsafe { viem_core_style_sheet_identity(0, &mut identity) }, ViemStatus::Ok);
    assert_eq!(identity.document_id, 0);
    assert_eq!(identity.document_revision, 0);
    assert_ne!(identity.style_sheet_revision, 0);
}

fn document_state(core: &TestCore) -> ViemDocumentState {
    let mut state = ViemDocumentState::default();
    assert_eq!(
        unsafe { viem_core_document_state(core.handle, &mut state) },
        ViemStatus::Ok
    );
    state
}

type CoreCopy = unsafe extern "C" fn(ViemCoreHandle, u64, *mut u8, u64, *mut u64) -> ViemStatus;

fn copy_core_bytes(function: CoreCopy, core: &TestCore, revision: u64) -> Vec<u8> {
    let mut required = 0;
    let status = unsafe { function(core.handle, revision, ptr::null_mut(), 0, &mut required) };
    assert_eq!(
        status,
        if required == 0 {
            ViemStatus::Ok
        } else {
            ViemStatus::BufferTooSmall
        }
    );
    let mut bytes = vec![0; required as usize];
    let output = if bytes.is_empty() {
        ptr::null_mut()
    } else {
        bytes.as_mut_ptr()
    };
    assert_eq!(
        unsafe {
            function(
                core.handle,
                revision,
                output,
                bytes.len() as u64,
                &mut required,
            )
        },
        ViemStatus::Ok
    );
    bytes
}

fn key(kind: u32, codepoint: u32) -> ViemKeyInput {
    ViemKeyInput {
        kind,
        codepoint,
        modifiers: 0,
    }
}

fn utf8_slice(bytes: &[u8]) -> ViemUtf8Slice {
    ViemUtf8Slice {
        data: if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        },
        length: bytes.len() as u64,
    }
}

struct TestClipboardPayload(ViemClipboardPayloadHandle);

impl Drop for TestClipboardPayload {
    fn drop(&mut self) {
        assert_eq!(viem_clipboard_payload_release(self.0), ViemStatus::Ok);
    }
}

fn clipboard_payload(text: &[u8]) -> TestClipboardPayload {
    let mut handle = 0;
    assert_eq!(
        unsafe { viem_clipboard_payload_create(utf8_slice(text), utf8_slice(b""), &mut handle) },
        ViemStatus::Ok
    );
    TestClipboardPayload(handle)
}

fn add_test_view(
    core: &TestCore,
    context: *mut FakeProviderContext,
) -> (ViemViewId, ViemCoreOutcome) {
    let provider = provider(context.cast(), fake_shape_batch);
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(
        unsafe {
            viem_core_view_add(
                core.handle,
                &ViemViewOptions::default(),
                &provider,
                &mut view,
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    (view, outcome)
}

/// Shared deterministic measurement provider for the table ABI regression suite.
pub(super) struct TableFfiFixture {
    pub handle: ViemCoreHandle,
    pub view: ViemViewId,
    _core: TestCore,
    _provider: Box<FakeProviderContext>,
}
impl Drop for TableFfiFixture {
    fn drop(&mut self) { assert_eq!(viem_core_view_remove(self.handle, self.view), ViemStatus::Ok); }
}
pub(super) fn table_ffi_fixture(source: &[u8], format: u32) -> TableFfiFixture {
    let core = create_core(source, ViemDocumentOptions { format, ..Default::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *provider);
    TableFfiFixture { handle: core.handle, view, _core: core, _provider: provider }
}

#[test]
fn recovered_layout_warnings_are_exact_bounded_and_do_not_replay_source_edits() {
    let source = b"Markdown [link](url) with text\n\nMore text.";
    let core = create_core(source, ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() });
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    context.fail_next = Some(ViemStatus::ProviderFailure);
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) }, ViemStatus::Ok);
    let calls = context.shape_calls;
    let mut required = 0;
    assert_eq!(unsafe { viem_core_view_copy_layout_diagnostics(core.handle, view, &info.identity, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    assert!(required > 0 && required <= 8192);
    let mut bytes = vec![0xa5; required as usize];
    assert_eq!(unsafe { viem_core_view_copy_layout_diagnostics(core.handle, view, &info.identity, bytes.as_mut_ptr(), 1, &mut required) }, ViemStatus::BufferTooSmall);
    assert!(bytes.iter().all(|b| *b == 0xa5), "short outputs are never partially written");
    assert_eq!(unsafe { viem_core_view_copy_layout_diagnostics(core.handle, view, &info.identity, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    assert!(String::from_utf8(bytes).unwrap().contains("using the default system font"));
    assert_eq!(context.shape_calls, calls, "warning export must never shape");
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, core.revision), source);
    assert_eq!(document_state(&core).flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);

    assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, u32::from('i')), &mut outcome) }, ViemStatus::Ok);
    context.fail_next = Some(ViemStatus::ProviderFailure);
    assert_eq!(unsafe { test_send_text(core.handle, view, b"X".as_ptr(), 1, &mut outcome) }, ViemStatus::Ok);
    let state = document_state(&core);
    let mut expected = b"X".to_vec(); expected.extend(source);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, state.document_revision), expected);
    required = 99;
    assert_eq!(unsafe { viem_core_view_copy_layout_diagnostics(core.handle, view, &info.identity, ptr::null_mut(), 0, &mut required) }, ViemStatus::StaleRevision);
    assert_eq!(required, 0);
    assert_eq!(unsafe { viem_core_view_copy_layout_diagnostics(core.handle, view, ptr::null(), ptr::null_mut(), 0, &mut required) }, ViemStatus::NullPointer);
    assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome) }, ViemStatus::Ok);
    assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, u32::from('u')), &mut outcome) }, ViemStatus::Ok);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, document_state(&core).document_revision), source);
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[allow(dead_code)]
struct CopiedEffectBatch {
    info: ViemEffectBatchInfo,
    clipboard_writes: Vec<ViemClipboardWrite>,
    ex_requests: Vec<ViemExFrontendRequest>,
    ex_options: Vec<ViemExOptionDisplay>,
    ex_marks: Vec<ViemExMark>,
    ex_registers: Vec<ViemExRegister>,
    ex_jumps: Vec<ViemExJump>,
    ex_text_lines: Vec<ViemExTextLine>,
    file_formats: Vec<u32>,
    hard_breaks: Vec<u64>,
    strings: Vec<u8>,
}

impl CopiedEffectBatch {
    fn text(&self, reference: ViemEffectBytesRef) -> &str {
        let start = usize::try_from(reference.offset).unwrap();
        let length = usize::try_from(reference.length).unwrap();
        std::str::from_utf8(&self.strings[start..start + length]).unwrap()
    }
}

fn copy_effect_batch(handle: ViemEffectBatchHandle) -> CopiedEffectBatch {
    let mut info = ViemEffectBatchInfo::default();
    assert_eq!(
        unsafe { viem_effect_batch_info(handle, &mut info) },
        ViemStatus::Ok
    );
    let mut borrowed = ViemEffectBatchView::default();
    assert_eq!(unsafe { viem_effect_batch_read(handle, &mut borrowed) }, ViemStatus::Ok);
    assert_eq!(borrowed.info, info);
    let clipboard_writes = unsafe { std::slice::from_raw_parts(borrowed.clipboard_writes, info.clipboard_write_count as usize) }.to_vec();
    let ex_requests = unsafe { std::slice::from_raw_parts(borrowed.ex_requests, info.ex_request_count as usize) }.to_vec();
    let ex_options = unsafe { std::slice::from_raw_parts(borrowed.ex_options, info.ex_option_count as usize) }.to_vec();
    let ex_marks = unsafe { std::slice::from_raw_parts(borrowed.ex_marks, info.ex_mark_count as usize) }.to_vec();
    let ex_registers = unsafe { std::slice::from_raw_parts(borrowed.ex_registers, info.ex_register_count as usize) }.to_vec();
    let ex_jumps = unsafe { std::slice::from_raw_parts(borrowed.ex_jumps, info.ex_jump_count as usize) }.to_vec();
    let ex_text_lines = unsafe { std::slice::from_raw_parts(borrowed.ex_text_lines, info.ex_text_line_count as usize) }.to_vec();
    let file_formats = unsafe { std::slice::from_raw_parts(borrowed.file_formats, info.file_format_count as usize) }.to_vec();
    let hard_breaks = unsafe { std::slice::from_raw_parts(borrowed.hard_breaks, info.hard_break_count as usize) }.to_vec();
    let strings = unsafe { std::slice::from_raw_parts(borrowed.strings, info.string_bytes as usize) }.to_vec();
    CopiedEffectBatch {
        info,
        clipboard_writes,
        ex_requests,
        ex_options,
        ex_marks,
        ex_registers,
        ex_jumps,
        ex_text_lines,
        file_formats,
        hard_breaks,
        strings,
    }
}

fn host_key(
    core: &TestCore,
    view: ViemViewId,
    input: ViemKeyInput,
    entries: &[ViemClipboardTurnEntry],
) -> (ViemStatus, ViemCoreOutcome, ViemEffectBatchHandle) {
    let context = ViemCommandTurnContext {
        clipboards: if entries.is_empty() {
            ptr::null()
        } else {
            entries.as_ptr()
        },
        clipboard_count: entries.len() as u64,
        ..ViemCommandTurnContext::default()
    };
    let mut outcome = ViemCoreOutcome::default();
    let mut effects = 0;
    let status = unsafe {
        viem_core_view_send_key_with_host_context(
            core.handle,
            view,
            &input,
            &context,
            &mut outcome,
            &mut effects,
        )
    };
    (status, outcome, effects)
}

fn host_text(
    core: &TestCore,
    view: ViemViewId,
    text: &str,
) -> (ViemStatus, ViemCoreOutcome, ViemEffectBatchHandle) {
    let context = ViemCommandTurnContext::default();
    let mut outcome = ViemCoreOutcome::default();
    let mut effects = 0;
    let status = unsafe {
        viem_core_view_send_text_with_host_context(
            core.handle,
            view,
            text.as_ptr(),
            text.len() as u64,
            &context,
            &mut outcome,
            &mut effects,
        )
    };
    (status, outcome, effects)
}

fn host_chars(core: &TestCore, view: ViemViewId, chars: &str) {
    for character in chars.chars() {
        let (status, _, effects) = host_key(
            core,
            view,
            key(VIEM_KEY_CHARACTER, u32::from(character)),
            &[],
        );
        assert_eq!(status, ViemStatus::Ok);
        assert_eq!(effects, 0);
    }
}

fn host_ex(core: &TestCore, view: ViemViewId, command: &str) -> ViemEffectBatchHandle {
    host_chars(core, view, ":");
    let (status, _, effects) = host_text(core, view, command);
    assert_eq!(status, ViemStatus::Ok);
    assert_eq!(effects, 0);
    let (status, outcome, effects) = host_key(core, view, key(VIEM_KEY_ENTER, 0), &[]);
    assert_eq!(status, ViemStatus::Ok, "executing :{command}");
    assert_ne!(
        outcome.flags & VIEM_OUTCOME_HAS_EXTERNAL_EFFECTS,
        0,
        ":{command} did not publish external effects (status {})",
        outcome.command_status
    );
    assert_ne!(effects, 0, ":{command} did not publish an effect batch");
    effects
}

#[test]
fn host_context_turns_exchange_clipboards_and_own_raw_ex_effects() {
    let mut core = create_core("a".as_bytes(), ViemDocumentOptions::default());
    let mut provider_context = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *provider_context);

    let stale = clipboard_payload(b"stale");
    let payload = stale.0;
    drop(stale);
    let bad_entry = ViemClipboardTurnEntry {
        flags: VIEM_CLIPBOARD_TURN_HAS_READ,
        target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        generation: 4,
        payload,
    };
    let mut rejected_outcome = ViemCoreOutcome {
        flags: u32::MAX,
        ..ViemCoreOutcome::default()
    };
    let mut rejected_effect = u64::MAX;
    let bad_context = ViemCommandTurnContext {
        clipboards: &bad_entry,
        clipboard_count: 1,
        ..ViemCommandTurnContext::default()
    };
    assert_eq!(
        unsafe {
            viem_core_view_send_key_with_host_context(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, u32::from('x')),
                &bad_context,
                &mut rejected_outcome,
                &mut rejected_effect,
            )
        },
        ViemStatus::InvalidHandle
    );
    assert_eq!(rejected_outcome, ViemCoreOutcome::default());
    assert_eq!(rejected_effect, 0);
    assert_eq!(document_state(&core).document_revision, 0);

    host_chars(&core, view, "\"+");
    let pasted = clipboard_payload("世界👋".as_bytes());
    let read_entry = ViemClipboardTurnEntry {
        flags: VIEM_CLIPBOARD_TURN_HAS_READ,
        target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        generation: 77,
        payload: pasted.0,
    };
    let (status, paste_outcome, paste_effects) = host_key(
        &core,
        view,
        key(VIEM_KEY_CHARACTER, u32::from('p')),
        &[read_entry],
    );
    assert_eq!(status, ViemStatus::Ok);
    assert_ne!(paste_outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    assert_eq!(paste_effects, 0, "a clipboard read emits no host write");
    let revision = paste_outcome.document_revision;
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &core, revision),
        "a世界👋".as_bytes()
    );

    host_chars(&core, view, "\"+y");
    let writable = ViemClipboardTurnEntry {
        flags: VIEM_CLIPBOARD_TURN_WRITABLE,
        target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        ..ViemClipboardTurnEntry::default()
    };
    let (status, yank_outcome, yank_effects) = host_key(
        &core,
        view,
        key(VIEM_KEY_CHARACTER, u32::from('y')),
        &[writable],
    );
    assert_eq!(status, ViemStatus::Ok);
    assert_ne!(yank_outcome.flags & VIEM_OUTCOME_HAS_EXTERNAL_EFFECTS, 0);
    assert_ne!(yank_effects, 0);
    let yank = copy_effect_batch(yank_effects);
    assert_eq!(yank.clipboard_writes.len(), 1);
    let write = yank.clipboard_writes[0];
    assert_eq!(write.target, VIEM_CLIPBOARD_TARGET_CLIPBOARD);
    assert_eq!(write.register_kind, VIEM_REGISTER_KIND_LINE);
    assert_ne!(write.flags & VIEM_CLIPBOARD_WRITE_HAS_PORTABLE_REGISTER, 0);
    assert_eq!(yank.text(write.plain_text), "a世界👋\n");
    assert_eq!(viem_effect_batch_release(yank_effects), ViemStatus::Ok);

    let write_effects = host_ex(&core, view, "w");
    let captured = copy_effect_batch(write_effects);
    assert_eq!(captured.ex_requests.len(), 1);
    assert_eq!(captured.ex_requests[0].kind, VIEM_EX_FRONTEND_WRITE);
    assert_eq!(captured.ex_requests[0].flags, 0);
    assert_eq!(
        captured.ex_requests[0].document_id,
        captured.info.document_id
    );
    assert_eq!(
        captured.ex_requests[0].document_revision,
        captured.info.document_revision
    );

    // The immutable raw request remains usable after the originating core and
    // its current revision no longer exist. Release, rather than core lifetime,
    // is the sole ownership boundary.
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
    let after_destroy = copy_effect_batch(write_effects);
    assert_eq!(after_destroy.info, captured.info);
    assert_eq!(after_destroy.ex_requests, captured.ex_requests);
    assert_eq!(viem_effect_batch_release(write_effects), ViemStatus::Ok);
    assert_eq!(
        viem_effect_batch_release(write_effects),
        ViemStatus::InvalidHandle
    );
    let mut stale_info = ViemEffectBatchInfo {
        batch_handle: u64::MAX,
        ..ViemEffectBatchInfo::default()
    };
    assert_eq!(
        unsafe { viem_effect_batch_info(write_effects, &mut stale_info) },
        ViemStatus::InvalidHandle
    );
    assert_eq!(stale_info, ViemEffectBatchInfo::default());
}

#[test]
fn register_effect_captures_both_clipboards_from_the_executing_turn() {
    let core = create_core(b"a", ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *provider);
    host_chars(&core, view, ":registers");
    let clipboard = clipboard_payload(b"clipboard");
    let primary = clipboard_payload(b"primary");
    let entries = [
        (VIEM_CLIPBOARD_TARGET_CLIPBOARD, clipboard.0),
        (VIEM_CLIPBOARD_TARGET_PRIMARY, primary.0),
    ]
    .map(|(target, payload)| ViemClipboardTurnEntry {
        flags: VIEM_CLIPBOARD_TURN_HAS_READ,
        target,
        generation: 1,
        payload,
    });
    let (status, _, effects) = host_key(&core, view, key(VIEM_KEY_ENTER, 0), &entries);
    drop((clipboard, primary));
    assert_eq!(status, ViemStatus::Ok);
    let batch = copy_effect_batch(effects);
    assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok);
    for (name, text) in [('+', "clipboard"), ('*', "primary")] {
        let register = batch
            .ex_registers
            .iter()
            .find(|r| r.name == u32::from(name))
            .unwrap();
        assert_eq!(batch.text(register.text), text);
    }
}

#[test]
fn ex_info_effects_capture_marks_registers_jumps_and_printed_text() {
    let core = create_core(
        "α one\nβ two\nγ three".as_bytes(),
        ViemDocumentOptions::default(),
    );
    let mut provider_context = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *provider_context);

    host_chars(&core, view, "maG\"ayy");

    let marks_handle = host_ex(&core, view, "marks a");
    let marks = copy_effect_batch(marks_handle);
    assert_eq!(marks.ex_requests[0].kind, VIEM_EX_FRONTEND_MARKS);
    assert_eq!(
        (
            marks.ex_requests[0].first_payload,
            marks.ex_requests[0].payload_count
        ),
        (0, 1)
    );
    assert_eq!(marks.ex_marks.len(), 1);
    assert_eq!(marks.ex_marks[0].name, u32::from('a'));
    assert_eq!(marks.ex_marks[0].utf8_offset, 0);
    assert_eq!(marks.ex_marks[0].hard_line_index, 0);
    assert_eq!(marks.ex_marks[0].grapheme_column, 0);
    assert_eq!(marks.text(marks.ex_marks[0].line_text), "α one");
    assert_eq!(viem_effect_batch_release(marks_handle), ViemStatus::Ok);

    let registers_handle = host_ex(&core, view, "registers a");
    let registers = copy_effect_batch(registers_handle);
    assert_eq!(registers.ex_requests[0].kind, VIEM_EX_FRONTEND_REGISTERS);
    assert_eq!(registers.ex_registers.len(), 1);
    assert_eq!(registers.ex_registers[0].name, u32::from('a'));
    assert_eq!(
        registers.ex_registers[0].register_kind,
        VIEM_REGISTER_KIND_LINE
    );
    assert_eq!(registers.text(registers.ex_registers[0].text), "γ three\n");
    assert_eq!(viem_effect_batch_release(registers_handle), ViemStatus::Ok);

    let jumps_handle = host_ex(&core, view, "jumps");
    let jumps = copy_effect_batch(jumps_handle);
    assert_eq!(jumps.ex_requests[0].kind, VIEM_EX_FRONTEND_JUMPS);
    assert_eq!(jumps.ex_jumps.len(), 2);
    assert_eq!(jumps.ex_jumps[0].hard_line_index, 0);
    assert_eq!(jumps.ex_jumps[1].hard_line_index, 2);
    assert_eq!(jumps.ex_jumps[1].flags, VIEM_EX_JUMP_CURRENT);
    assert_eq!(jumps.text(jumps.ex_jumps[1].line_text), "γ three");
    assert_eq!(viem_effect_batch_release(jumps_handle), ViemStatus::Ok);

    let print_handle = host_ex(&core, view, "1,2s/o/o/p");
    let printed = copy_effect_batch(print_handle);
    assert_eq!(printed.ex_requests[0].kind, VIEM_EX_FRONTEND_PRINT_LINES);
    assert_eq!(printed.ex_requests[0].flags, VIEM_EX_FRONTEND_HAS_RANGE);
    assert_eq!(
        (
            printed.ex_requests[0].first_payload,
            printed.ex_requests[0].payload_count
        ),
        (0, 2)
    );
    assert_eq!(printed.ex_text_lines.len(), 2);
    assert_eq!(printed.text(printed.ex_text_lines[0].text), "α one");
    assert_eq!(printed.text(printed.ex_text_lines[1].text), "β two");
    assert_eq!(viem_effect_batch_release(print_handle), ViemStatus::Ok);
}

#[test]
fn views_of_one_markdown_buffer_show_preview_and_source_independently() {
    let options = ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() };
    let mut core = create_core(b"# Title\n\n*body*\n", options);
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider((&mut *context as *mut FakeProviderContext).cast(), fake_shape_batch);
    let add = |display| {
        let options = ViemViewOptions { display, ..Default::default() };
        let (mut view, mut outcome) = (0, ViemCoreOutcome::default());
        assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::Ok);
        view
    };
    let preview = add(VIEM_VIEW_DISPLAY_DEFAULT);
    let source = add(VIEM_VIEW_DISPLAY_SOURCE);
    let state = |view| {
        let mut state = ViemDocumentState::default();
        assert_eq!(unsafe { viem_core_view_document_state(core.handle, view, &mut state) }, ViemStatus::Ok);
        state
    };
    let display = |view| {
        let mut display = u32::MAX;
        assert_eq!(unsafe { viem_core_view_display(core.handle, view, &mut display) }, ViemStatus::Ok);
        display
    };
    assert_eq!(display(preview), VIEM_VIEW_DISPLAY_PREVIEW);
    assert_eq!(display(source), VIEM_VIEW_DISPLAY_SOURCE);
    assert_eq!(state(preview).format, VIEM_FORMAT_MARKDOWN);
    assert_eq!(state(source).format, VIEM_FORMAT_CODE);
    assert_ne!(state(preview).document_revision, state(source).document_revision,
        "each projection has its own revisions");
    // A formatted snapshot names its own projection, whichever view the core
    // addressed last.
    let read = |state: ViemDocumentState| {
        let request = ViemFormattedUtf8Range {
            identity: ViemFormattedSnapshotIdentity { document_id: state.document_id, document_revision: state.document_revision },
            utf8_start: 0, utf8_end: 5,
        };
        let (mut bytes, mut required) = ([0u8; 5], 0);
        assert_eq!(unsafe { viem_core_copy_formatted_utf8_range(core.handle, &request, bytes.as_mut_ptr(), 5, &mut required) },
            ViemStatus::Ok);
        bytes
    };
    let (preview_state, source_state) = (state(preview), state(source));
    assert_eq!(&read(preview_state), b"Title");
    assert_eq!(&read(source_state), b"# Tit");
    assert_eq!(&read(preview_state), b"Title");
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(unsafe { viem_core_view_set_display(core.handle, preview, VIEM_VIEW_DISPLAY_SOURCE, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(state(preview).format, VIEM_FORMAT_CODE);
    assert_eq!(state(source).document_revision, state(preview).document_revision);
    assert_eq!(unsafe { viem_core_view_set_display(core.handle, preview, 99, &mut outcome) }, ViemStatus::InvalidArgument);
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
}

#[test]
fn diff_view_write_requests_use_the_buffer_revision() {
    let core = create_core(b"# Title\r\n\r\n*body*\r\n", ViemDocumentOptions {
        format: VIEM_FORMAT_MARKDOWN,
        ..Default::default()
    });
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (_preview, _) = add_test_view(&core, &mut *context);
    let (diff, mut outcome) = add_test_view(&core, &mut *context);
    assert_eq!(unsafe {
        viem_core_view_set_display(core.handle, diff, VIEM_VIEW_DISPLAY_DIFF, &mut outcome)
    }, ViemStatus::Ok);
    host_chars(&core, diff, "A revised");
    assert_eq!(host_key(&core, diff, key(VIEM_KEY_ESCAPE, 0), &[]).0, ViemStatus::Ok);

    let state = document_state(&core);
    let mut ranged_write = None;
    for (command, kind) in [
        ("w", VIEM_EX_FRONTEND_WRITE),
        ("saveas renamed.md", VIEM_EX_FRONTEND_SAVE_AS),
        ("x", VIEM_EX_FRONTEND_XIT),
        ("3w excerpt.md", VIEM_EX_FRONTEND_WRITE),
        ("3wq excerpt.md", VIEM_EX_FRONTEND_WRITE_QUIT),
    ] {
        let effects = host_ex(&core, diff, command);
        let batch = copy_effect_batch(effects);
        assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok);
        assert_ne!(batch.info.document_revision, state.document_revision,
            "the diff view and the buffer default use distinct projection revisions");
        let [request] = batch.ex_requests.as_slice() else {
            panic!("expected one Ex request for :{command}");
        };
        assert_eq!(request.kind, kind, ":{command}");
        assert_eq!(request.document_id, state.document_id, ":{command}");
        assert_eq!(request.document_revision, state.document_revision, ":{command}");
        if command.starts_with('3') {
            assert_ne!(request.flags & VIEM_EX_FRONTEND_HAS_RANGE, 0);
            let mut bytes = [0; 8];
            let (mut required, mut complete) = (0, 0);
            assert_eq!(unsafe {
                viem_core_copy_source_range_bytes(core.handle, request.document_id, request.document_revision,
                    request.hard_line_start, request.hard_line_end, bytes.as_mut_ptr(), bytes.len() as u64,
                    &mut required, &mut complete)
            }, ViemStatus::Ok);
            assert_eq!(&bytes, b"*body*\r\n");
            assert_eq!(required, bytes.len() as u64);
            assert_eq!(complete, 0);
            ranged_write = Some(*request);
        }
    }
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, state.document_revision),
        b"# Title revised\r\n\r\n*body*\r\n");

    let request = ranged_write.unwrap();
    host_chars(&core, diff, "A newer");
    assert_eq!(host_key(&core, diff, key(VIEM_KEY_ESCAPE, 0), &[]).0, ViemStatus::Ok);
    let (mut required, mut complete) = (0, 0);
    assert_eq!(unsafe {
        viem_core_copy_source_range_bytes(core.handle, request.document_id, request.document_revision,
            request.hard_line_start, request.hard_line_end, ptr::null_mut(), 0, &mut required, &mut complete)
    }, ViemStatus::StaleRevision);
}

#[test]
fn preview_display_is_unsupported_for_a_buffer_that_is_not_markdown() {
    let mut core = create_core(b"plain text\n", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider((&mut *context as *mut FakeProviderContext).cast(), fake_shape_batch);
    let (mut view, mut outcome) = (0, ViemCoreOutcome::default());
    assert_eq!(unsafe { viem_core_view_add(core.handle, &ViemViewOptions::default(), &provider, &mut view, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_view_set_display(core.handle, view, VIEM_VIEW_DISPLAY_PREVIEW, &mut outcome) },
        ViemStatus::UnsupportedOperation);
    assert_eq!(unsafe { viem_core_view_set_display(core.handle, view, VIEM_VIEW_DISPLAY_DIFF, &mut outcome) }, ViemStatus::Ok);
    let mut state = ViemDocumentState::default();
    assert_eq!(unsafe { viem_core_view_document_state(core.handle, view, &mut state) }, ViemStatus::Ok);
    assert_eq!(state.format, VIEM_FORMAT_CODE, "a diff view shows Code");
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
}

#[test]
fn view_creation_applies_zoom_and_limits_the_wrap_default_to_code() {
    let mut core = create_core(b"first\nsecond", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider((&mut *context as *mut FakeProviderContext).cast(), fake_shape_batch);
    let mut options = ViemViewOptions { scale: 1.5, disable_code_wrap: 1, ..Default::default() };
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    for display in [VIEM_VIEW_DISPLAY_DEFAULT, VIEM_VIEW_DISPLAY_DIFF] {
        options.display = display;
        assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::Ok);
        let mut viewport = ViemViewportState::default();
        assert_eq!(unsafe { viem_core_view_viewport_state(core.handle, view, &mut viewport) }, ViemStatus::Ok);
        assert_eq!(viewport.scale, 1.5);
        assert_eq!(viewport.flags & VIEM_VIEWPORT_STATE_WRAP != 0, display == VIEM_VIEW_DISPLAY_DEFAULT);
        assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    }
    for (scale, disable) in [(f32::NAN, 0), (0.1, 0), (1., 2)] {
        options.scale = scale;
        options.disable_code_wrap = disable;
        assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::InvalidArgument);
        assert_eq!(view, 0);
    }
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
}

#[test]
fn view_creation_applies_initial_padding_and_rejects_invalid_values() {
    let mut core = create_core(b"first\nsecond", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider((&mut *context as *mut FakeProviderContext).cast(), fake_shape_batch);
    let mut options = ViemViewOptions { padding_top: 10.0, padding_left: 17.0, padding_bottom: 12.0, padding_right: 23.0, ..Default::default() };
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::Ok);
    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) }, ViemStatus::Ok);
    assert_eq!(info.content_insets, ViemLayoutInsets { top: 10.0, left: 17.0, bottom: 12.0, right: 23.0 });
    let initial = info.identity;
    assert_eq!(viem_core_view_set_padding(core.handle, view, 10.0, 17.0, 12.0, 23.0), ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) }, ViemStatus::Ok);
    assert_eq!(info.identity, initial);
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    for value in [f32::NAN, f32::INFINITY, -1.0] {
        options.padding_left = value;
        assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::InvalidArgument);
        assert_eq!(view, 0);
    }
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
}

#[test]
fn completion_anchor_exports_exact_layout_and_rejects_geometry_from_before_resize() {
    let mut core = create_core(b"alphabet almanac\nal", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider((&mut *context as *mut FakeProviderContext).cast(), fake_shape_batch);
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    let options = ViemViewOptions { width: 400.0, height: 200.0, ..ViemViewOptions::default() };
    assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) }, ViemStatus::Ok);
    host_chars(&core, view, "GA");
    assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CONTROL_CHARACTER, 'p' as u32), &mut outcome) }, ViemStatus::Ok);
    let mut first = ViemCompletionInfo::default();
    assert_eq!(unsafe { viem_core_view_completion_info(core.handle, view, &mut first) }, ViemStatus::Ok);
    assert_ne!(first.flags & VIEM_COMPLETION_HAS_ANCHOR, 0);
    assert_eq!(first.flags & VIEM_COMPLETION_RIGHT_TO_LEFT, 0);
    assert_eq!(first.anchor_layout.view_id, view);
    assert_eq!(first.anchor_layout.document_revision, first.document_revision);
    assert!(first.anchor_rect.height > 0.0);
    assert_eq!(first.anchor_rect.width, 0.0);
    assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CONTROL_CHARACTER, 'p' as u32), &mut outcome) }, ViemStatus::Ok);
    let mut second = ViemCompletionInfo::default();
    assert_eq!(unsafe { viem_core_view_completion_info(core.handle, view, &mut second) }, ViemStatus::Ok);
    assert_eq!(first.anchor_rect, second.anchor_rect);
    assert_ne!(first.anchor_layout.layout_revision, second.anchor_layout.layout_revision);
    assert_eq!(unsafe { viem_core_view_resize(core.handle, view, 320.0, 180.0, &mut outcome) }, ViemStatus::Ok);
    let mut resized = ViemCompletionInfo::default();
    assert_eq!(unsafe { viem_core_view_completion_info(core.handle, view, &mut resized) }, ViemStatus::Ok);
    assert_eq!(second.generation, resized.generation, "resize retains the candidate selection");
    assert_ne!(second.anchor_layout, resized.anchor_layout);
    let mut count = 99;
    assert_eq!(unsafe { viem_core_view_copy_completion_items(core.handle, view, &second, ptr::null_mut(), 0, &mut count) }, ViemStatus::StaleRevision);
    assert_eq!(count, 0);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, core.revision), b"alphabet almanac\nal");
    assert_eq!(viem_core_destroy(core.handle), ViemStatus::Ok);
    core.handle = 0;
}

#[test]
fn callback_backed_core_round_trips_controller_view_and_exact_source() {
    let mut core = create_core(
        b"caf\xe9\r\n",
        ViemDocumentOptions {
            encoding: VIEM_ENCODING_LATIN1,
            file_format: VIEM_FILE_FORMAT_DOS,
            ..ViemDocumentOptions::default()
        },
    );
    assert_eq!(core.revision, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"caf\xe9\r\n"
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &core, 0),
        "café\n".as_bytes()
    );

    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider(
        (&mut *context as *mut FakeProviderContext).cast(),
        fake_shape_batch,
    );
    let options = ViemViewOptions {
        width: 240.0,
        height: 100.0,
        ..ViemViewOptions::default()
    };
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome,) },
        ViemStatus::Ok
    );
    assert_eq!(view, 1);
    assert_eq!(outcome.document_revision, 0);
    assert_eq!(outcome.mode, VIEM_MODE_NORMAL);
    assert_eq!(outcome.view_id, view);
    assert_eq!(outcome.measurement_environment_id, 0xa11c_e001);
    assert_eq!(outcome.metrics_generation, 1);
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_LAYOUT, 0);
    assert!(context.saw_complete_request);
    assert!(context.shape_calls > 0);
    assert_eq!(context.reentrant_status, ViemStatus::CoreBusy as u32);

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(outcome.mode, VIEM_MODE_INSERT);
    assert_eq!(outcome.command_status, VIEM_COMMAND_STATUS_COMPLETE);
    assert_ne!(outcome.flags & VIEM_OUTCOME_MODE_CHANGED, 0);

    assert_eq!(
        unsafe { test_send_text(core.handle, view, b"!".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 1);
    assert_ne!(outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_POSITION_MAP, 0);
    core.revision = 1;
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 1),
        b"!caf\xe9\r\n"
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &core, 1),
        "!café\n".as_bytes()
    );

    assert_eq!(
        unsafe { viem_core_view_resize(core.handle, view, 120.0, 50.0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_LAYOUT_CHANGED, 0);
    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, view, 0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_LAYOUT, 0);

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    assert_eq!(
        unsafe { viem_core_view_state(core.handle, view, &mut outcome) },
        ViemStatus::InvalidView
    );
    let mut replacement_view = 0;
    assert_eq!(
        unsafe {
            viem_core_view_add(
                core.handle,
                &options,
                &provider,
                &mut replacement_view,
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(replacement_view, 2, "removed view IDs must not be reused");
    assert_eq!(
        viem_core_view_remove(core.handle, replacement_view),
        ViemStatus::Ok
    );
}

#[test]
fn core_create_detects_encoding_losslessly_and_explicit_values_remain_forced() {
    fn utf16_source(text: &str, little_endian: bool) -> Vec<u8> {
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in text.encode_utf16() {
            let encoded = if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            };
            bytes.extend_from_slice(&encoded);
        }
        bytes
    }

    let cases = [
        (
            b"plain UTF-8 \xf0\x9f\x98\x80".to_vec(),
            VIEM_ENCODING_UTF8,
            "plain UTF-8 😀".as_bytes().to_vec(),
            false,
        ),
        (
            [vec![0xef, 0xbb, 0xbf], "BOM café".as_bytes().to_vec()].concat(),
            VIEM_ENCODING_UTF8,
            "BOM café".as_bytes().to_vec(),
            true,
        ),
        (
            utf16_source("little 😀", true),
            VIEM_ENCODING_UTF16_LE,
            "little 😀".as_bytes().to_vec(),
            true,
        ),
        (
            utf16_source("big 😀", false),
            VIEM_ENCODING_UTF16_BE,
            "big 😀".as_bytes().to_vec(),
            true,
        ),
        (
            b"caf\xe9".to_vec(),
            VIEM_ENCODING_LATIN1,
            "café".as_bytes().to_vec(),
            false,
        ),
        (
            vec![0xf0, 0x28, 0x8c, 0x28],
            VIEM_ENCODING_LATIN1,
            "ð(\u{8c}(".as_bytes().to_vec(),
            false,
        ),
        (
            vec![0xef, 0xbb, 0xbf, 0xff],
            VIEM_ENCODING_UTF8,
            "\u{fffd}".as_bytes().to_vec(),
            true,
        ),
        // Automatic detection deliberately does not guess BOM-less UTF-16.
        // These bytes are valid UTF-8 containing NUL scalars, so UTF-8 wins.
        (
            vec![b'A', 0, b'B', 0],
            VIEM_ENCODING_UTF8,
            vec![b'A', 0, b'B', 0],
            false,
        ),
    ];

    for (source, expected_encoding, expected_text, expected_bom) in cases {
        let core = create_core(
            &source,
            ViemDocumentOptions {
                encoding: VIEM_ENCODING_DETECT,
                file_format: VIEM_FILE_FORMAT_UNIX,
                ..ViemDocumentOptions::default()
            },
        );
        let state = document_state(&core);
        assert_eq!(state.encoding, expected_encoding, "source {source:?}");
        assert_eq!(
            state.flags & VIEM_DOCUMENT_STATE_HAS_BOM != 0,
            expected_bom,
            "source {source:?}"
        );
        assert_eq!(
            copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
            source,
            "detection must not rewrite authoritative bytes"
        );
        assert_eq!(
            copy_core_bytes(viem_core_copy_formatted_utf8, &core, 0),
            expected_text,
            "source {source:?}"
        );
    }

    // The historical Rust convenience default remains an explicit UTF-8
    // request. Invalid UTF-8 is therefore preserved as an opaque diagnostic
    // projection instead of silently switching that existing caller to
    // Latin-1.
    assert_eq!(ViemDocumentOptions::default().encoding, VIEM_ENCODING_UTF8);
    let forced_utf8_source = b"caf\xe9";
    let forced_utf8 = create_core(
        forced_utf8_source,
        ViemDocumentOptions {
            encoding: VIEM_ENCODING_UTF8,
            ..ViemDocumentOptions::default()
        },
    );
    assert_eq!(document_state(&forced_utf8).encoding, VIEM_ENCODING_UTF8);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &forced_utf8, 0),
        forced_utf8_source
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &forced_utf8, 0),
        "caf\u{fffd}".as_bytes()
    );

    // Explicit Latin-1 also remains authoritative even when the bytes begin
    // with a signature another policy would recognize as a UTF-8 BOM.
    let forced_latin1_source = [0xef, 0xbb, 0xbf, b'A'];
    let forced_latin1 = create_core(
        &forced_latin1_source,
        ViemDocumentOptions {
            encoding: VIEM_ENCODING_LATIN1,
            ..ViemDocumentOptions::default()
        },
    );
    let forced_latin1_state = document_state(&forced_latin1);
    assert_eq!(forced_latin1_state.encoding, VIEM_ENCODING_LATIN1);
    assert_eq!(forced_latin1_state.flags & VIEM_DOCUMENT_STATE_HAS_BOM, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &forced_latin1, 0),
        "ï»¿A".as_bytes()
    );
}

#[test]
fn native_paragraph_style_request_is_revision_and_selection_checked() {
    let core = create_core(
        b"Heading\n\nBody",
        ViemDocumentOptions {
            format: VIEM_FORMAT_MARKDOWN,
            ..Default::default()
        },
    );
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let mut selection = ViemLogicalSelectionIdentity::default();
    assert_eq!(
        unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) },
        ViemStatus::Ok
    );
    let mut outcome = ViemCoreOutcome::default();
    let request = ViemSetParagraphStyle {
        level: 2,
        expected_selection: selection,
    };
    assert_eq!(
        unsafe { viem_core_view_set_paragraph_style(core.handle, view, &request, &mut outcome) },
        ViemStatus::Ok
    );
    let state = document_state(&core);
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_source_bytes,
            &core,
            state.document_revision
        ),
        b"## Heading\n\nBody"
    );
    assert_eq!(
        unsafe { viem_core_view_set_paragraph_style(core.handle, view, &request, &mut outcome) },
        ViemStatus::StaleRevision
    );
    let invalid = ViemSetParagraphStyle {
        level: 7,
        ..request
    };
    assert_eq!(
        unsafe { viem_core_view_set_paragraph_style(core.handle, view, &invalid, &mut outcome) },
        ViemStatus::InvalidArgument
    );
}

#[test]
fn strikethrough_ffi_preserves_source_undo_and_checked_selection() {
    for format in [VIEM_FORMAT_MARKDOWN] {
        let core = create_core(b"word", ViemDocumentOptions { format, ..Default::default() });
        let mut provider = Box::new(FakeProviderContext::new(core.handle));
        let (view, mut outcome) = add_test_view(&core, provider.as_mut());
        for character in ['v', '$'] {
            assert_eq!(unsafe { test_send_key(core.handle, view,
                &key(VIEM_KEY_CHARACTER, character as u32), &mut outcome) }, ViemStatus::Ok);
        }
        let mut selection = ViemLogicalSelectionIdentity::default();
        assert_eq!(unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) }, ViemStatus::Ok);
        assert_eq!(unsafe { viem_core_view_set_strikethrough(core.handle, view, &selection, 2, &mut outcome) }, ViemStatus::InvalidArgument);
        assert_eq!(unsafe { viem_core_view_set_strikethrough(core.handle, view, ptr::null(), 1, &mut outcome) }, ViemStatus::NullPointer);
        let overlapping = (&mut outcome as *mut ViemCoreOutcome).cast::<ViemLogicalSelectionIdentity>();
        assert_eq!(unsafe { viem_core_view_set_strikethrough(core.handle, view, overlapping, 1, &mut outcome) }, ViemStatus::InvalidArgument);
        let state = document_state(&core);
        assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, state.document_revision), b"word");
        assert_eq!(unsafe { viem_core_view_set_strikethrough(core.handle, view, &selection, 1, &mut outcome) }, ViemStatus::Ok);
        let state = document_state(&core);
        assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, state.document_revision), b"~~word~~");
        let mut decoration = 99;
        assert_eq!(unsafe { viem_core_view_strikethrough_state(core.handle, view, &mut decoration) }, ViemStatus::Ok);
        assert_eq!(decoration, VIEM_SEMANTIC_STYLE_STATE_ON);
        assert_eq!(unsafe { viem_core_view_set_strikethrough(core.handle, view, &selection, 0, &mut outcome) }, ViemStatus::StaleRevision);
        assert_eq!(unsafe { viem_core_view_undo(core.handle, view, &mut outcome) }, ViemStatus::Ok);
        let state = document_state(&core);
        assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, state.document_revision), b"word");
    }
}

#[test]
fn native_format_encoding_and_list_requests_validate_exact_identity() {
    let core = create_core(b"__alpha__\n\nbeta", ViemDocumentOptions { format: VIEM_FORMAT_CODE, ..ViemDocumentOptions::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let state = document_state(&core);
    let mut outcome = ViemCoreOutcome::default();
    let mode = ViemSetDocumentMode {
        mode: VIEM_DOCUMENT_MODE_MARKDOWN,
        document_id: state.document_id,
        document_revision: state.document_revision,
    };
    let set_mode = |outcome: &mut ViemCoreOutcome| {
        let mut effects = 0;
        let status = unsafe { viem_core_view_set_document_mode_with_effects(core.handle, view, &mode,
            ptr::null(), 0, outcome, &mut effects) };
        discard_test_effects(status, effects)
    };
    assert_eq!(set_mode(&mut outcome), ViemStatus::Ok);
    let changed = document_state(&core);
    assert_eq!(changed.format, VIEM_FORMAT_MARKDOWN);
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_source_bytes,
            &core,
            changed.document_revision
        ),
        b"__alpha__\n\nbeta"
    );
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            changed.document_revision
        ),
        b"alpha\nbeta"
    );
    assert_eq!(set_mode(&mut outcome), ViemStatus::StaleRevision);
    let encoding = ViemSetEncoding {
        encoding: VIEM_ENCODING_UTF16_LE,
        document_id: changed.document_id,
        document_revision: changed.document_revision,
    };
    assert_eq!(
        unsafe { test_set_encoding(core.handle, view, &encoding, &mut outcome) },
        ViemStatus::Ok
    );
    let changed = document_state(&core);
    assert_eq!(changed.encoding, VIEM_ENCODING_UTF16_LE);
    let mut selection = ViemLogicalSelectionIdentity::default();
    assert_eq!(
        unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) },
        ViemStatus::Ok
    );
    assert_eq!(selection.kind, VIEM_LOGICAL_SELECTION_KIND_NONE);
    let list = ViemSetListStyle {
        style: VIEM_LIST_STYLE_BULLET,
        expected_selection: selection,
    };
    assert_eq!(
        unsafe { viem_core_view_set_list_style(core.handle, view, &list, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_set_list_style(core.handle, view, &list, &mut outcome) },
        ViemStatus::StaleRevision
    );
    let mut effects = 0;
    assert_eq!(
        unsafe {
            viem_core_view_set_document_mode_with_effects(
                core.handle, view, ptr::null(), ptr::null(), 0, &mut outcome, &mut effects,
            )
        },
        ViemStatus::NullPointer
    );
}

#[test]
fn document_state_flags_markdown_preview_and_literal_markdown_sources() {
    let core = create_core(b"# Heading\n", ViemDocumentOptions { format: VIEM_FORMAT_CODE, ..ViemDocumentOptions::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let markdown = |core: &TestCore| document_state(core).flags & VIEM_DOCUMENT_STATE_MARKDOWN_SOURCE != 0;
    let set_mode = |mode: u32, language: &str| {
        let state = document_state(&core);
        let request = ViemSetDocumentMode {
            mode,
            document_id: state.document_id,
            document_revision: state.document_revision,
        };
        let (mut outcome, mut effects) = (ViemCoreOutcome::default(), 0);
        let status = unsafe { viem_core_view_set_document_mode_with_effects(core.handle, view, &request,
            language.as_ptr(), language.len() as u64, &mut outcome, &mut effects) };
        assert_eq!(discard_test_effects(status, effects), ViemStatus::Ok);
    };
    assert!(!markdown(&core), "Code without a Markdown language");
    set_mode(VIEM_DOCUMENT_MODE_CODE, "markdown");
    assert!(markdown(&core), "literal Code with the Markdown language");
    set_mode(VIEM_DOCUMENT_MODE_CODE, "python");
    assert!(!markdown(&core), "Code with another explicit language");
    set_mode(VIEM_DOCUMENT_MODE_MARKDOWN, "");
    assert!(markdown(&core), "Markdown Preview");
    set_mode(VIEM_DOCUMENT_MODE_PLAIN_TEXT, "");
    assert!(!markdown(&core), "Plain Text");
}

#[test]
fn document_state_tracks_pipeline_history_file_format_and_native_save_point() {
    let source = "\u{feff}**a**\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let core = create_core(
        &source,
        ViemDocumentOptions {
            encoding: VIEM_ENCODING_UTF16_LE,
            format: VIEM_FORMAT_MARKDOWN,
            file_format: VIEM_FILE_FORMAT_DETECT,
        },
    );
    let initial = document_state(&core);
    assert_ne!(initial.document_id, 0);
    assert_eq!(initial.document_revision, 0);
    assert_eq!(initial.source_byte_count, source.len() as u64);
    assert_eq!(initial.encoding, VIEM_ENCODING_UTF16_LE);
    assert_eq!(initial.format, VIEM_FORMAT_MARKDOWN);
    assert_eq!(initial.file_format, VIEM_FILE_FORMAT_DOS);
    assert_eq!(initial.file_format_origin, VIEM_FILE_FORMAT_ORIGIN_DETECTED);
    assert_ne!(initial.flags & VIEM_DOCUMENT_STATE_HAS_BOM, 0);
    assert_eq!(
        initial.flags
            & (VIEM_DOCUMENT_STATE_CAN_UNDO
                | VIEM_DOCUMENT_STATE_CAN_REDO
                | VIEM_DOCUMENT_STATE_IS_DIRTY),
        0
    );
    assert_eq!(
        initial.undo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_NONE
    );
    assert_eq!(
        initial.redo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_NONE
    );

    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, b"x".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
        },
        ViemStatus::Ok
    );
    let edited = document_state(&core);
    assert_eq!(edited.document_revision, 1);
    assert_eq!(edited.source_byte_count, source.len() as u64 + 2);
    assert_eq!(edited.style_sheet_revision, initial.style_sheet_revision);
    assert_eq!(edited.encoding, initial.encoding);
    assert_eq!(edited.format, initial.format);
    assert_ne!(edited.flags & VIEM_DOCUMENT_STATE_HAS_BOM, 0);
    assert_ne!(edited.flags & VIEM_DOCUMENT_STATE_CAN_UNDO, 0);
    assert_ne!(edited.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_eq!(
        edited.undo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_TEXT
    );
    let mut viewport_before_save = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut viewport_before_save) },
        ViemStatus::Ok
    );

    let saved = ViemMarkSaved {
        document_id: edited.document_id,
        document_revision: edited.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_mark_saved(core.handle, &saved) },
        ViemStatus::Ok
    );
    let clean = document_state(&core);
    let mut viewport_after_save = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut viewport_after_save) },
        ViemStatus::Ok
    );
    assert_eq!(clean.document_revision, edited.document_revision);
    assert_eq!(viewport_after_save, viewport_before_save);
    assert_eq!(clean.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_ne!(clean.flags & VIEM_DOCUMENT_STATE_CAN_UNDO, 0);

    let format_request = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_UNIX,
        document_id: clean.document_id,
        document_revision: clean.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_view_set_file_format(core.handle, view, &format_request, &mut outcome) },
        ViemStatus::Ok
    );
    let converted = document_state(&core);
    assert_eq!(converted.style_sheet_revision, initial.style_sheet_revision);
    assert_eq!(converted.encoding, initial.encoding);
    assert_eq!(converted.format, initial.format);
    assert_ne!(converted.flags & VIEM_DOCUMENT_STATE_HAS_BOM, 0);
    assert_eq!(converted.file_format, VIEM_FILE_FORMAT_UNIX);
    assert_eq!(converted.file_format_origin, VIEM_FILE_FORMAT_ORIGIN_FORCED);
    assert_ne!(converted.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_eq!(
        converted.undo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_FILE_FORMAT
    );

    assert_eq!(
        unsafe { viem_core_view_undo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    let undone = document_state(&core);
    assert_eq!(undone.style_sheet_revision, initial.style_sheet_revision);
    assert_eq!(undone.file_format, VIEM_FILE_FORMAT_DOS);
    assert_eq!(undone.file_format_origin, VIEM_FILE_FORMAT_ORIGIN_DETECTED);
    assert_eq!(undone.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_ne!(undone.flags & VIEM_DOCUMENT_STATE_CAN_REDO, 0);
    assert_eq!(
        undone.redo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_FILE_FORMAT
    );
    assert_eq!(
        unsafe { viem_core_view_redo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );

    let stale_save = ViemMarkSaved {
        document_id: converted.document_id,
        document_revision: converted.document_revision,
    };
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, b"y".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_mark_saved(core.handle, &stale_save) },
        ViemStatus::StaleRevision
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, b"z".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
        },
        ViemStatus::Ok
    );
    let grouped = document_state(&core);
    assert_eq!(
        grouped.undo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_TEXT
    );
    assert_ne!(grouped.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_eq!(
        unsafe { viem_core_view_undo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_redo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    let current = document_state(&core);
    let exact_save = ViemMarkSaved {
        document_id: current.document_id,
        document_revision: current.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_mark_saved(core.handle, &exact_save) },
        ViemStatus::Ok
    );
    assert_eq!(
        document_state(&core).flags & VIEM_DOCUMENT_STATE_IS_DIRTY,
        0
    );

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn default_line_height_is_view_local_and_does_not_measure_visible_text() {
    let source = format!("# Heading\n\n{}", "Body\n\n".repeat(20_000));
    let core = create_core(source.as_bytes(), ViemDocumentOptions {
        format: VIEM_FORMAT_MARKDOWN, ..ViemDocumentOptions::default()
    });
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    let calls = context.shape_calls;
    let mut height = -1.0;
    assert_eq!(unsafe { viem_core_view_default_line_height(core.handle, view, &mut height) }, ViemStatus::Ok);
    assert!(height > 0.0);
    let original = height;
    assert_eq!(context.shape_calls, calls, "the query performs no font measurement or layout");
    assert_eq!(unsafe { viem_core_view_set_scale(core.handle, view, 1.5, &mut outcome) }, ViemStatus::Ok);
    let scaled_calls = context.shape_calls;
    assert_eq!(unsafe { viem_core_view_default_line_height(core.handle, view, &mut height) }, ViemStatus::Ok);
    assert_eq!(height, original * 1.5);
    assert_eq!(context.shape_calls, scaled_calls);
    assert_eq!(unsafe { viem_core_view_default_line_height(core.handle, view, std::ptr::null_mut()) }, ViemStatus::InvalidArgument);
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    height = -1.0;
    assert_eq!(unsafe { viem_core_view_default_line_height(core.handle, view, &mut height) }, ViemStatus::InvalidView);
    assert_eq!(height, -1.0, "failure leaves the result untouched");
}

#[test]
fn default_column_width_shapes_only_one_default_glyph_in_a_large_document() {
    let core = create_core("mixed text\n".repeat(20_000).as_bytes(),ViemDocumentOptions::default());
    let mut context=Box::new(FakeProviderContext::new(core.handle));
    let (view,mut outcome)=add_test_view(&core,&mut *context);
    let calls=context.shape_calls;let mut width=-1.0;
    assert_eq!(unsafe{viem_core_view_default_column_width(core.handle,view,&mut width)},ViemStatus::Ok);
    assert!(width>0.0);assert_eq!(context.shape_calls,calls+1);
    let original=width;
    assert_eq!(unsafe{viem_core_view_set_scale(core.handle,view,1.5,&mut outcome)},ViemStatus::Ok);
    let calls=context.shape_calls;
    assert_eq!(unsafe{viem_core_view_default_column_width(core.handle,view,&mut width)},ViemStatus::Ok);
    assert_eq!(width,original);assert_eq!(context.last_requested_scale,1.5);assert_eq!(context.shape_calls,calls+1);
    assert_eq!(viem_core_view_remove(core.handle,view),ViemStatus::Ok);
    width = -1.0;
    assert_eq!(unsafe{viem_core_view_default_column_width(core.handle,view,&mut width)},ViemStatus::InvalidView);assert_eq!(width,-1.0);
}

#[test]
fn typed_view_options_are_local_or_shared_and_fail_atomically() {
    let core = create_core(
        b"a\rb\n",
        ViemDocumentOptions {
            file_format: VIEM_FILE_FORMAT_UNIX,
            ..ViemDocumentOptions::default()
        },
    );
    let mut first_context = Box::new(FakeProviderContext::new(core.handle));
    let mut second_context = Box::new(FakeProviderContext::new(core.handle));
    let (first, mut outcome) = add_test_view(&core, &mut *first_context);
    let (second, _) = add_test_view(&core, &mut *second_context);
    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, first, 0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, second, 0, &mut outcome) },
        ViemStatus::Ok
    );

    let mut first_state = ViemViewportState::default();
    let mut second_state = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, first, &mut first_state) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, second, &mut second_state) },
        ViemStatus::Ok
    );
    assert_eq!(first_state.scale, 1.0);
    assert_eq!(second_state.scale, 1.0);

    let document_revision = outcome.document_revision;
    let first_configuration = first_state.configuration_generation;
    let second_configuration = second_state.configuration_generation;
    let first_shape_calls = first_context.shape_calls;
    let second_shape_calls = second_context.shape_calls;
    assert_eq!(
        unsafe { viem_core_view_set_scale(core.handle, first, 1.5, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_LAYOUT_CHANGED, 0);
    assert_eq!(outcome.document_revision, document_revision);
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, first, &mut first_state) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, second, &mut second_state) },
        ViemStatus::Ok
    );
    assert_eq!(first_state.scale, 1.5);
    assert_eq!(second_state.scale, 1.0);
    assert!(first_state.configuration_generation > first_configuration);
    assert_eq!(second_state.configuration_generation, second_configuration);
    assert_eq!(first_context.last_requested_scale, 1.5);
    assert_eq!(second_context.last_requested_scale, 1.0);
    assert!(first_context.shape_calls > first_shape_calls);
    assert_eq!(second_context.shape_calls, second_shape_calls);

    let scaled_state = first_state;
    for invalid in [0.0, -1.0, 0.249, 5.001, f32::NAN, f32::INFINITY] {
        outcome = ViemCoreOutcome {
            flags: u32::MAX,
            ..ViemCoreOutcome::default()
        };
        assert_eq!(
            unsafe { viem_core_view_set_scale(core.handle, first, invalid, &mut outcome) },
            ViemStatus::InvalidArgument
        );
        assert_eq!(outcome, ViemCoreOutcome::default());
        assert_eq!(
            unsafe { viem_core_view_viewport_state(core.handle, first, &mut first_state) },
            ViemStatus::Ok
        );
        assert_eq!(first_state, scaled_state);
    }

    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, second, &mut second_state) },
        ViemStatus::Ok
    );

    let before = document_state(&core);
    let invalid = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_DETECT,
        document_id: before.document_id,
        document_revision: before.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_view_set_file_format(core.handle, first, &invalid, &mut outcome) },
        ViemStatus::InvalidFileFormat
    );
    let stale = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_DOS,
        document_id: before.document_id,
        document_revision: before.document_revision.saturating_add(1),
    };
    assert_eq!(
        unsafe { viem_core_view_set_file_format(core.handle, first, &stale, &mut outcome) },
        ViemStatus::StaleRevision
    );
    let wrong_document = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_DOS,
        document_id: before.document_id.saturating_add(1),
        document_revision: before.document_revision,
    };
    assert_eq!(
        unsafe {
            viem_core_view_set_file_format(core.handle, first, &wrong_document, &mut outcome)
        },
        ViemStatus::InvalidArgument
    );
    let rejected = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_MAC,
        document_id: before.document_id,
        document_revision: before.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_view_set_file_format(core.handle, second, &rejected, &mut outcome) },
        ViemStatus::PolicyRequired
    );
    assert_eq!(document_state(&core), before);

    let valid = ViemSetFileFormat {
        file_format: VIEM_FILE_FORMAT_DOS,
        document_id: before.document_id,
        document_revision: before.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_view_set_file_format(core.handle, second, &valid, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    let shared = document_state(&core);
    assert_eq!(shared.file_format, VIEM_FILE_FORMAT_DOS);
    assert_eq!(
        shared.undo_action_category,
        VIEM_HISTORY_ACTION_CATEGORY_FILE_FORMAT
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, first, &mut first_state) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, second, &mut second_state) },
        ViemStatus::Ok
    );
    assert_eq!(first_state.document_revision, shared.document_revision);
    assert_eq!(second_state.document_revision, shared.document_revision);

    assert_eq!(viem_core_view_remove(core.handle, first), ViemStatus::Ok);
    assert_eq!(viem_core_view_remove(core.handle, second), ViemStatus::Ok);
}

#[test]
fn zoom_reflows_only_a_bounded_viewport_of_a_large_document() {
    let source = "short proportional line\n".repeat(100_000);
    let core = create_core(source.as_bytes(), ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    let mut before = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut before) },
        ViemStatus::Ok
    );

    context.shaped_bytes = 0;
    context.minimum_request_start = u64::MAX;
    context.maximum_request_end = 0;
    assert_eq!(
        unsafe { viem_core_view_set_scale(core.handle, view, 1.25, &mut outcome) },
        ViemStatus::Ok
    );

    let mut after = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut after) },
        ViemStatus::Ok
    );
    assert_eq!(after.scale, 1.25);
    assert!(after.configuration_generation > before.configuration_generation);
    assert_eq!(after.document_revision, before.document_revision);
    assert!(context.shaped_bytes < 10_000);
    assert!(context.maximum_request_end < source.len() as u64);

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn stale_metrics_retire_layout_across_view_queries_with_one_provider_read_each() {
    let core = create_core(b"a", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_LAYOUT, 0);

    context.metrics_generation += 1;
    context.metrics_calls.store(0, Ordering::Relaxed);
    assert_eq!(
        unsafe { viem_core_view_state(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(context.metrics_calls.load(Ordering::Relaxed), 1);
    assert_eq!(outcome.flags & VIEM_OUTCOME_HAS_LAYOUT, 0);
    assert_eq!(outcome.layout_revision, 0);
    assert_eq!(outcome.metrics_generation, context.metrics_generation);
    assert_eq!(
        outcome.measurement_environment_id,
        context.expected_environment
    );

    let mut viewport = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut viewport) },
        ViemStatus::Ok
    );
    assert_eq!(context.metrics_calls.load(Ordering::Relaxed), 2);
    assert_eq!(viewport.flags & VIEM_VIEWPORT_STATE_HAS_LAYOUT, 0);
    assert_eq!(viewport.layout_revision, 0);
    assert_eq!(viewport.metrics_generation, outcome.metrics_generation);

    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) },
        ViemStatus::LayoutUnavailable
    );
    assert_eq!(context.metrics_calls.load(Ordering::Relaxed), 3);
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn layout_snapshot_export_geometry_hit_testing_and_pointer_placement_are_revision_bound() {
    let core = create_core(b"abc\nfi", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.view_id, view);
    assert_eq!(info.identity.document_revision, 0);
    assert_ne!(info.identity.layout_revision, 0);
    assert!(info.row_count >= 2);
    assert!(info.cluster_count >= 4, "fi may be one shaping cluster");
    assert!(info.caret_count >= info.cluster_count);
    assert!(info.total_height > 0.0);
    assert!(info.coverage_y_end > info.coverage_y_start);

    let mut queried = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_snapshot(
                core.handle,
                view,
                &info.identity,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut queried,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(queried, info);

    let mut wrong_view = info.identity;
    wrong_view.view_id += 1;
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_snapshot(
                core.handle,
                view,
                &wrong_view,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut queried,
            )
        },
        ViemStatus::StaleRevision
    );

    let mut rows = vec![ViemVisualRow::default(); info.row_count as usize];
    let mut clusters = vec![ViemPositionedCluster::default(); info.cluster_count as usize];
    let mut carets = vec![ViemPositionedCaret::default(); info.caret_count as usize];
    let mut copied = ViemLayoutSnapshotInfo::default();
    rows[0].row_index = u64::MAX;
    clusters[0].text_start = u64::MAX;
    carets[0].text_offset = u64::MAX;
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_snapshot(
                core.handle,
                view,
                &ViemLayoutSnapshotIdentity {
                    ..info.identity
                },
                rows.as_mut_ptr(),
                rows.len().saturating_sub(1) as u64,
                clusters.as_mut_ptr(),
                clusters.len() as u64,
                carets.as_mut_ptr(),
                carets.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(copied, info);
    assert_eq!(rows[0].row_index, u64::MAX, "rows must not be partial");
    assert_eq!(
        clusters[0].text_start,
        u64::MAX,
        "clusters must not be partial"
    );
    assert_eq!(
        carets[0].text_offset,
        u64::MAX,
        "carets must not be partial"
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_snapshot(
                core.handle,
                view,
                &info.identity,
                rows.as_mut_ptr(),
                rows.len() as u64,
                clusters.as_mut_ptr(),
                clusters.len() as u64,
                carets.as_mut_ptr(),
                carets.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(copied, info);
    for (row_index, row) in rows.iter().enumerate() {
        assert_eq!(row.row_index, row_index as u64);
        assert!(row.text_start <= row.text_end);
        assert!(row.hard_line_start <= row.text_start);
        assert!(row.text_end <= row.hard_line_end);
        assert!(row.baseline >= row.y);
        assert_eq!(row.line_advance, row.ascent + row.descent + row.leading);
        assert!((row.first_cluster + row.cluster_count) <= info.cluster_count);
        assert!((row.first_caret + row.caret_count) <= info.caret_count);
    }
    for cluster in &clusters {
        assert!(cluster.text_start < cluster.text_end);
        assert!(cluster.advance > 0.0);
        assert_ne!(cluster.flags & VIEM_POSITIONED_CLUSTER_HAS_RENDER_RUN, 0);
        assert_eq!(cluster.render_run.owner, 0xf00d);
        assert_eq!(
            cluster.render_run.metrics_generation,
            info.identity.metrics_generation
        );
    }

    let row = rows.first().unwrap();
    let logical = carets
        .iter()
        .find(|caret| caret.text_offset == 1 && caret.affinity == VIEM_BOUNDARY_AFFINITY_DOWNSTREAM)
        .copied()
        .unwrap();
    let caret_request = ViemLayoutCaretRequest {
        affinity: logical.affinity,
        identity: info.identity,
        text_offset: logical.text_offset,
    };
    let mut geometry = ViemLayoutCaretGeometry::default();
    assert_eq!(
        unsafe { viem_core_view_caret_geometry(core.handle, view, &caret_request, &mut geometry) },
        ViemStatus::Ok
    );
    assert_eq!(geometry.point.text_offset, logical.text_offset);
    assert_eq!(geometry.point.affinity, logical.affinity);
    assert_eq!(geometry.rect.x, logical.x);
    assert_eq!(geometry.rect.y, row.y);
    assert_eq!(geometry.rect.height, row.ascent + row.descent);

    let hit_request = ViemLayoutHitTestRequest {
        flags: 0,
        identity: info.identity,
        x: logical.x,
        y: row.y + 1.0,
    };
    let mut hit = ViemLayoutCaretPoint::default();
    assert_eq!(
        unsafe { viem_core_view_layout_hit_test(core.handle, view, &hit_request, &mut hit) },
        ViemStatus::Ok
    );
    assert_eq!(hit.document_id, info.identity.document_id);
    assert_eq!(hit.document_revision, info.identity.document_revision);
    assert_eq!(hit.layout_revision, info.identity.layout_revision);

    let first = &clusters[0];
    for (flags, expected) in [(0, first.text_end), (VIEM_LAYOUT_HIT_TEST_POINTER_DOWN, first.text_start)] {
        let request = ViemLayoutHitTestRequest { flags, x: first.x + first.advance * 0.9, ..hit_request };
        let mut result = ViemLayoutCaretPoint::default();
        assert_eq!(unsafe { viem_core_view_layout_hit_test(core.handle, view, &request, &mut result) }, ViemStatus::Ok);
        assert_eq!(result.text_offset, expected);
    }
    let mut preview = ViemPointerCaret::default();
    let mut before_preview = ViemViewPresentation::default();
    assert_eq!(unsafe { viem_core_view_presentation(core.handle, view, &mut before_preview) }, ViemStatus::Ok);
    let preview_request = ViemLayoutHitTestRequest { x: clusters[1].x + clusters[1].advance * 0.9, flags: 0, ..hit_request };
    assert_eq!(unsafe { viem_core_view_pointer_caret(core.handle, view, &preview_request, &mut preview) }, ViemStatus::Ok);
    assert_eq!(preview.caret_shape, VIEM_CARET_SHAPE_CELL);
    assert_eq!(preview.text_start, clusters[1].text_start);
    assert_eq!(preview.text_end, clusters[1].text_end);
    assert_eq!(preview.flags, 0);
    let mut after_preview = ViemViewPresentation::default();
    assert_eq!(unsafe { viem_core_view_presentation(core.handle, view, &mut after_preview) }, ViemStatus::Ok);
    assert_eq!(before_preview, after_preview, "preview is observational");
    let current = ViemLayoutHitTestRequest { x: clusters[0].x + clusters[0].advance * 0.9, ..preview_request };
    assert_eq!(unsafe { viem_core_view_pointer_caret(core.handle, view, &current, &mut preview) }, ViemStatus::Ok);
    assert_eq!(preview.flags, VIEM_POINTER_CARET_CURRENT);
    let mut stale = preview_request; stale.identity.document_revision += 1;
    assert_eq!(unsafe { viem_core_view_pointer_caret(core.handle, view, &stale, &mut preview) }, ViemStatus::StaleRevision);
    assert_eq!(preview, ViemPointerCaret::default());
    let malformed = ViemLayoutHitTestRequest { flags: 1, ..preview_request };
    assert_eq!(unsafe { viem_core_view_pointer_caret(core.handle, view, &malformed, &mut preview) }, ViemStatus::InvalidArgument);
    assert_eq!(unsafe { viem_core_view_pointer_caret(core.handle, view, &preview_request, ptr::null_mut()) }, ViemStatus::NullPointer);

    let invalid_hit = ViemLayoutHitTestRequest { flags: 1 << 31, ..hit_request };
    assert_eq!(unsafe { viem_core_view_layout_hit_test(core.handle, view, &invalid_hit, &mut hit) }, ViemStatus::InvalidArgument);
    let invalid_gesture = ViemPlaceCursor { flags: VIEM_PLACE_CURSOR_BEGIN_POINTER_GESTURE | VIEM_PLACE_CURSOR_EXTEND_SELECTION,
        document_revision: info.identity.document_revision, ..Default::default() };
    assert_eq!(unsafe { viem_core_view_place_cursor(core.handle, view, &invalid_gesture, &mut outcome) }, ViemStatus::InvalidArgument);

    let place = ViemPlaceCursor {
        flags: 0,
        document_revision: hit.document_revision,
        text_offset: hit.text_offset,
        affinity: hit.affinity,
    };
    assert_eq!(
        unsafe { viem_core_view_place_cursor(core.handle, view, &place, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.cursor_utf8_offset, hit.text_offset);
    let mut presentation = ViemViewPresentation::default();
    assert_eq!(
        unsafe { viem_core_view_presentation(core.handle, view, &mut presentation) },
        ViemStatus::Ok
    );
    assert_eq!(presentation.cursor_utf8_offset, hit.text_offset);
    assert_eq!(presentation.cursor_affinity, hit.affinity);

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'v' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    let extend = ViemPlaceCursor {
        flags: VIEM_PLACE_CURSOR_EXTEND_SELECTION,
        text_offset: 2,
        affinity: VIEM_BOUNDARY_AFFINITY_DOWNSTREAM,
        ..place
    };
    assert_eq!(
        unsafe { viem_core_view_place_cursor(core.handle, view, &extend, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_presentation(core.handle, view, &mut presentation) },
        ViemStatus::Ok
    );
    assert_eq!(presentation.mode, VIEM_MODE_VISUAL_CHARACTER);
    assert_ne!(
        presentation.flags & VIEM_VIEW_PRESENTATION_HAS_VISUAL_ANCHOR,
        0
    );
    assert_eq!(presentation.visual_anchor_utf8_offset, hit.text_offset);
    assert_eq!(presentation.cursor_utf8_offset, 2);

    let stale_identity = info.identity;
    assert_eq!(
        unsafe { viem_core_view_resize(core.handle, view, 300.0, 120.0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_snapshot(
                core.handle,
                view,
                &stale_identity,
                rows.as_mut_ptr(),
                rows.len() as u64,
                clusters.as_mut_ptr(),
                clusters.len() as u64,
                carets.as_mut_ptr(),
                carets.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::StaleRevision
    );

    context.metrics_generation += 1;
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) },
        ViemStatus::LayoutUnavailable
    );

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn layout_paint_export_is_exact_revision_bound_and_uses_explicit_rgba_flags() {
    let core = create_core(b"paint", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    let mut paint = ViemLayoutPaintInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_paint_info(core.handle, view, &mut paint) },
        ViemStatus::Ok
    );
    assert_eq!(paint.identity.view_id, view);
    assert_eq!(
        paint.canvas_background,
        ViemRgba {
            red: 1.0,
            green: 1.0,
            blue: 1.0,
            alpha: 1.0,
        }
    );
    assert_eq!(
        paint.default_paint.flags,
        VIEM_TEXT_PAINT_DEFAULT_FOREGROUND
    );
    assert_eq!(paint.flags, VIEM_LAYOUT_PAINT_DEFAULT_CANVAS);
    assert_eq!(
        paint.default_paint.foreground,
        ViemRgba {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        }
    );
    assert_eq!(paint.default_paint.background, ViemRgba::default());
    assert_eq!(paint.paint_run_count, 0);

    let mut copied = ViemLayoutPaintInfo::default();
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_paint(
                core.handle,
                view,
                &paint.identity,
                ptr::null_mut(),
                0,
                &mut copied,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(copied, paint);

    let mut wrong_view = paint.identity;
    wrong_view.view_id += 1;
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_paint(
                core.handle,
                view,
                &wrong_view,
                ptr::null_mut(),
                0,
                &mut copied,
            )
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(copied, ViemLayoutPaintInfo::default());

    let stale = paint.identity;
    assert_eq!(
        unsafe { viem_core_view_resize(core.handle, view, 320.0, 180.0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_layout_paint(
                core.handle,
                view,
                &stale,
                ptr::null_mut(),
                0,
                &mut copied,
            )
        },
        ViemStatus::StaleRevision
    );

    context.metrics_generation += 1;
    assert_eq!(
        unsafe { viem_core_view_layout_paint_info(core.handle, view, &mut paint) },
        ViemStatus::LayoutUnavailable
    );
    assert_eq!(paint, ViemLayoutPaintInfo::default());

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn command_line_export_is_exact_kind_cursor_and_utf8_state() {
    let core = create_core(b"text", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    let mut info = ViemCommandLineInfo::default();
    assert_eq!(
        unsafe { viem_core_view_command_line_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_COMMAND_LINE_KIND_NONE);
    assert_eq!(info.identity.view_id, view);
    assert_eq!(info.identity.document_revision, 0);
    assert_eq!(info.utf8_length, 0);
    let mut copied_info = ViemCommandLineInfo::default();
    assert_eq!(
        unsafe {
            viem_core_view_copy_command_line(
                core.handle,
                view,
                &info.identity,
                ptr::null_mut(),
                0,
                &mut copied_info,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(copied_info, info);

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, ':' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    let command = "set cafés";
    assert_eq!(
        unsafe {
            test_send_text(
                core.handle,
                view,
                command.as_ptr(),
                command.len() as u64,
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_command_line_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_COMMAND_LINE_KIND_EX);
    assert_eq!(info.utf8_length, command.len() as u64);
    assert_eq!(info.cursor_utf8_offset, command.len() as u64);

    let mut bytes = vec![0xa5; command.len()];
    assert_eq!(
        unsafe {
            viem_core_view_copy_command_line(
                core.handle,
                view,
                &info.identity,
                bytes.as_mut_ptr(),
                bytes.len().saturating_sub(1) as u64,
                &mut copied_info,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(copied_info, info);
    assert!(bytes.iter().all(|byte| *byte == 0xa5));
    assert_eq!(
        unsafe {
            viem_core_view_copy_command_line(
                core.handle,
                view,
                &info.identity,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut copied_info,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(bytes, command.as_bytes());

    let stale = info.identity;
    assert_eq!(
        unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_LEFT, 0), &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_command_line(
                core.handle,
                view,
                &stale,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut copied_info,
            )
        },
        ViemStatus::StaleRevision,
        "command cursor movement must stale an otherwise unchanged export"
    );
    assert_eq!(copied_info, ViemCommandLineInfo::default());

    for (prefix, expected_kind) in [
        ('/', VIEM_COMMAND_LINE_KIND_SEARCH_FORWARD),
        ('?', VIEM_COMMAND_LINE_KIND_SEARCH_BACKWARD),
    ] {
        assert_eq!(
            unsafe {
                test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
            },
            ViemStatus::Ok
        );
        assert_eq!(
            unsafe {
                test_send_key(
                    core.handle,
                    view,
                    &key(VIEM_KEY_CHARACTER, prefix as u32),
                    &mut outcome,
                )
            },
            ViemStatus::Ok
        );
        assert_eq!(
            unsafe { viem_core_view_command_line_info(core.handle, view, &mut info) },
            ViemStatus::Ok
        );
        assert_eq!(info.identity.kind, expected_kind);
        assert_eq!(info.utf8_length, 0);
        assert_eq!(info.cursor_utf8_offset, 0);
    }

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn visual_line_export_uses_wrapped_rows_and_the_physical_line_policy() {
    for source in ["abcdefgh ijklmnop qrstuvwxyz\nTail"] {
        let core = create_core(
            source.as_bytes(),
            ViemDocumentOptions {
                format: VIEM_FORMAT_PLAIN_TEXT,
                ..ViemDocumentOptions::default()
            },
        );
        let mut context = Box::new(FakeProviderContext::new(core.handle));
        let (view, mut outcome) = add_test_view(&core, &mut *context);
        assert_eq!(
            unsafe { viem_core_view_resize(core.handle, view, 90., 250., &mut outcome) },
            ViemStatus::Ok
        );
        let mut layout = ViemLayoutSnapshotInfo::default();
        assert_eq!(
            unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout) },
            ViemStatus::Ok
        );
        let mut rows = vec![ViemVisualRow::default(); layout.row_count as usize];
        let mut clusters = vec![ViemPositionedCluster::default(); layout.cluster_count as usize];
        let mut carets = vec![ViemPositionedCaret::default(); layout.caret_count as usize];
        assert_eq!(
            unsafe {
                viem_core_view_copy_layout_snapshot(
                    core.handle,
                    view,
                    &layout.identity,
                    rows.as_mut_ptr(),
                    rows.len() as u64,
                    clusters.as_mut_ptr(),
                    clusters.len() as u64,
                    carets.as_mut_ptr(),
                    carets.len() as u64,
                    &mut ViemLayoutSnapshotInfo::default(),
                )
            },
            ViemStatus::Ok
        );
        let visual_end = rows[0].text_end;
        let physical_end = source.find('\n').unwrap() as u64 + 1;
        assert_ne!(
            visual_end, physical_end,
            "fixture must distinguish row and source line"
        );
        for (mode, expected_end) in [(0, visual_end), (1, physical_end)] {
            assert_eq!(
                unsafe { viem_core_view_set_line_mode(core.handle, view, mode, &mut outcome) },
                ViemStatus::Ok
            );
            assert_eq!(
                unsafe {
                    test_send_key(
                        core.handle,
                        view,
                        &key(VIEM_KEY_CHARACTER, 'V' as u32),
                        &mut outcome,
                    )
                },
                ViemStatus::Ok
            );
            let mut info = ViemVisualSelectionInfo::default();
            assert_eq!(
                unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
                ViemStatus::Ok
            );
            let mut segments =
                vec![ViemVisualSelectionSegment::default(); info.segment_count as usize];
            let mut rectangles =
                vec![ViemVisualSelectionRectangle::default(); info.rectangle_count as usize];
            assert_eq!(
                unsafe {
                    viem_core_view_copy_visual_selection(
                        core.handle,
                        view,
                        &info.identity,
                        segments.as_mut_ptr(),
                        segments.len() as u64,
                        rectangles.as_mut_ptr(),
                        rectangles.len() as u64,
                        &mut ViemVisualSelectionInfo::default(),
                    )
                },
                ViemStatus::Ok
            );
            assert_eq!(segments.len(), 1);
            assert_eq!(segments[0].text_start, 0);
            assert_eq!(
                segments[0].text_end, expected_end,
                "mode={mode}"
            );
            assert_eq!(
                unsafe {
                    test_send_key(
                        core.handle,
                        view,
                        &key(VIEM_KEY_ESCAPE, 0),
                        &mut outcome,
                    )
                },
                ViemStatus::Ok
            );
        }
        let mut presentation = ViemViewPresentation::default();
        for (kind, expected) in [
            (
                VIEM_KEY_DOCUMENT_END,
                source.len() as u64 - 1,
            ),
            (VIEM_KEY_DOCUMENT_START, 0),
        ] {
            assert_eq!(
                unsafe { test_send_key(core.handle, view, &key(kind, 0), &mut outcome) },
                ViemStatus::Ok
            );
            assert_eq!(
                unsafe { viem_core_view_presentation(core.handle, view, &mut presentation) },
                ViemStatus::Ok
            );
            assert_eq!(presentation.cursor_utf8_offset, expected);
        }
        assert_eq!(document_state(&core).document_revision, 0);
    }
}

#[test]
fn visual_selection_export_preserves_character_line_and_block_semantics() {
    let core = create_core(b"ab\ncd", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    let mut info = ViemVisualSelectionInfo::default();
    assert_eq!(
        unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_VISUAL_SELECTION_KIND_NONE);
    assert_eq!(info.segment_count, 0);
    assert_eq!(info.rectangle_count, 0);

    for character in ['v', 'l'] {
        assert_eq!(
            unsafe {
                test_send_key(
                    core.handle,
                    view,
                    &key(VIEM_KEY_CHARACTER, character as u32),
                    &mut outcome,
                )
            },
            ViemStatus::Ok
        );
    }
    assert_eq!(
        unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_VISUAL_SELECTION_KIND_CHARACTER);
    assert_eq!(info.segment_count, 1);
    assert!(info.rectangle_count >= 1);
    let mut character_segments =
        vec![ViemVisualSelectionSegment::default(); info.segment_count as usize];
    let mut character_rectangles =
        vec![ViemVisualSelectionRectangle::default(); info.rectangle_count as usize];
    let mut copied = ViemVisualSelectionInfo::default();
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &info.identity,
                character_segments.as_mut_ptr(),
                character_segments.len() as u64,
                character_rectangles.as_mut_ptr(),
                character_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(copied, info);
    assert_eq!(character_segments[0].text_start, 0);
    assert_eq!(character_segments[0].text_end, 2);
    assert_eq!(character_segments[0].flags, 0);
    assert!(character_rectangles
        .iter()
        .all(|rectangle| rectangle.segment_index == 0));

    assert_eq!(
        unsafe {
            test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'V' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_VISUAL_SELECTION_KIND_LINE);
    let mut line_segments =
        vec![ViemVisualSelectionSegment::default(); info.segment_count as usize];
    let mut line_rectangles =
        vec![ViemVisualSelectionRectangle::default(); info.rectangle_count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &info.identity,
                line_segments.as_mut_ptr(),
                line_segments.len() as u64,
                line_rectangles.as_mut_ptr(),
                line_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(line_segments.len(), 1);
    assert_eq!(line_segments[0].text_start, 0);
    assert_eq!(
        line_segments[0].text_end, 3,
        "Linewise includes the hard break"
    );
    assert!(line_rectangles
        .iter()
        .any(|rectangle| rectangle.rect.width == 0.0));

    assert_eq!(
        unsafe {
            test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, '0' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    for input in [
        key(VIEM_KEY_CONTROL_CHARACTER, 'v' as u32),
        key(VIEM_KEY_CHARACTER, 'l' as u32),
        key(VIEM_KEY_CHARACTER, 'j' as u32),
    ] {
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, &mut outcome) },
            ViemStatus::Ok
        );
    }
    assert_eq!(
        unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.identity.kind, VIEM_VISUAL_SELECTION_KIND_BLOCK);
    assert_eq!(info.segment_count, 2);
    let mut block_segments =
        vec![ViemVisualSelectionSegment::default(); info.segment_count as usize];
    let mut block_rectangles =
        vec![ViemVisualSelectionRectangle::default(); info.rectangle_count as usize];
    block_segments[0].text_start = u64::MAX;
    block_rectangles[0].rect.x = f32::MAX;
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &info.identity,
                block_segments.as_mut_ptr(),
                block_segments.len().saturating_sub(1) as u64,
                block_rectangles.as_mut_ptr(),
                block_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(copied, info);
    assert_eq!(block_segments[0].text_start, u64::MAX);
    assert_eq!(block_rectangles[0].rect.x, f32::MAX);
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &info.identity,
                block_segments.as_mut_ptr(),
                block_segments.len() as u64,
                block_rectangles.as_mut_ptr(),
                block_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        block_segments
            .iter()
            .map(|segment| segment.text_start..segment.text_end)
            .collect::<Vec<_>>(),
        vec![0..2, 3..5]
    );
    let block_flags = VIEM_VISUAL_SELECTION_SEGMENT_HAS_VISUAL_ROW
        | VIEM_VISUAL_SELECTION_SEGMENT_HAS_HARD_LINE
        | VIEM_VISUAL_SELECTION_SEGMENT_HAS_EDGE_AFFINITIES;
    for (index, segment) in block_segments.iter().enumerate() {
        assert_eq!(segment.flags, block_flags);
        assert_eq!(segment.row_index, index as u64);
        assert_eq!(segment.hard_line_index, index as u64);
        assert!(matches!(
            segment.left_affinity,
            VIEM_BOUNDARY_AFFINITY_UPSTREAM | VIEM_BOUNDARY_AFFINITY_DOWNSTREAM
        ));
        assert!(matches!(
            segment.right_affinity,
            VIEM_BOUNDARY_AFFINITY_UPSTREAM | VIEM_BOUNDARY_AFFINITY_DOWNSTREAM
        ));
    }
    assert!(block_rectangles.windows(2).all(|pair| {
        (pair[0].row_index, pair[0].rect.x) <= (pair[1].row_index, pair[1].rect.x)
    }));
    for rectangle in &block_rectangles {
        assert!(rectangle.segment_index < block_segments.len() as u64);
        assert_eq!(
            rectangle.row_index,
            block_segments[rectangle.segment_index as usize].row_index
        );
    }

    let stale_selection = info.identity;
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'h' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &stale_selection,
                block_segments.as_mut_ptr(),
                block_segments.len() as u64,
                block_rectangles.as_mut_ptr(),
                block_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::StaleRevision,
        "Visual motion without relayout must stale the selection state token"
    );
    assert_eq!(copied, ViemVisualSelectionInfo::default());

    let stale_layout = {
        assert_eq!(
            unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut info) },
            ViemStatus::Ok
        );
        info.identity
    };
    assert_eq!(
        unsafe { viem_core_view_resize(core.handle, view, 320.0, 160.0, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(
                core.handle,
                view,
                &stale_layout,
                block_segments.as_mut_ptr(),
                block_segments.len() as u64,
                block_rectangles.as_mut_ptr(),
                block_rectangles.len() as u64,
                &mut copied,
            )
        },
        ViemStatus::StaleRevision
    );

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn native_find_selection_is_exact_literal_and_reveal_requires_visual_state() {
    let core = create_core(b"a.c abc a.c", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    assert_eq!(
        unsafe { viem_core_view_reveal_selection(core.handle, view, &mut outcome) },
        ViemStatus::InvalidRange
    );
    assert_eq!(outcome, ViemCoreOutcome::default());

    for input in [
        key(VIEM_KEY_CHARACTER, 'v' as u32),
        key(VIEM_KEY_CHARACTER, '2' as u32),
        key(VIEM_KEY_CHARACTER, 'l' as u32),
    ] {
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, &mut outcome) },
            ViemStatus::Ok
        );
    }

    let mut selection = ViemVisualSelectionInfo::default();
    assert_eq!(
        unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut selection) },
        ViemStatus::Ok
    );
    assert_eq!(
        selection.identity.kind,
        VIEM_VISUAL_SELECTION_KIND_CHARACTER
    );
    let (status, work) = viem_core::document::measure_document_work(|| unsafe {
        viem_core_view_use_selection_for_find(core.handle, view, &selection.identity, &mut outcome)
    });
    assert_eq!(status, ViemStatus::Ok);
    assert_eq!(work.whole_text_copied_bytes(), 0);
    assert_eq!(outcome.cursor_utf8_offset, 2);
    assert_eq!(outcome.document_revision, 0);

    let stale = selection.identity;
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'h' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_use_selection_for_find(core.handle, view, &stale, &mut outcome) },
        ViemStatus::StaleRevision
    );
    assert_eq!(outcome, ViemCoreOutcome::default());

    assert_eq!(
        unsafe { viem_core_view_reveal_selection(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    for input in [
        key(VIEM_KEY_ESCAPE, 0),
        key(VIEM_KEY_CHARACTER, '0' as u32),
        key(VIEM_KEY_CHARACTER, 'n' as u32),
    ] {
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, &mut outcome) },
            ViemStatus::Ok
        );
    }
    assert_eq!(
        outcome.cursor_utf8_offset, 8,
        "selection metacharacters must remain literal in the core search"
    );

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn visual_selection_preserves_logical_extent_outside_partial_layout_coverage() {
    let source = "row\n".repeat(3_000);
    let core = create_core(source.as_bytes(), ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);
    let mut layout = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout) },
        ViemStatus::Ok
    );
    assert_eq!(layout.flags & VIEM_LAYOUT_SNAPSHOT_FULL_DOCUMENT, 0);

    for character in ['V', 'G'] {
        assert_eq!(
            unsafe {
                test_send_key(
                    core.handle,
                    view,
                    &key(VIEM_KEY_CHARACTER, character as u32),
                    &mut outcome,
                )
            },
            ViemStatus::Ok
        );
    }
    for top in [None, Some(10_000.0), Some(0.0)] {
        if let Some(top) = top {
            let mut state = ViemViewportState::default();
            assert_eq!(
                unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
                ViemStatus::Ok
            );
            let request = ViemViewportOrigin {
                flags: VIEM_VIEWPORT_ORIGIN_HAS_TOP,
                top,
                expected_document_id: state.document_id,
                expected_document_revision: state.document_revision,
                expected_layout_revision: state.layout_revision,
                expected_configuration_generation: state.configuration_generation,
                expected_measurement_environment_id: state.measurement_environment_id,
                expected_metrics_generation: state.metrics_generation,
                ..ViemViewportOrigin::default()
            };
            assert_eq!(
                unsafe {
                    viem_core_view_set_viewport_origin(core.handle, view, &request, &mut outcome)
                },
                ViemStatus::Ok
            );
        }
        let mut selection = ViemVisualSelectionInfo::default();
        assert_eq!(
            unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut selection) },
            ViemStatus::Ok
        );
        assert_eq!(selection.identity.kind, VIEM_VISUAL_SELECTION_KIND_LINE);
        assert_eq!(selection.segment_count, 1);
        assert!(selection.rectangle_count > 0);
        let mut segment = ViemVisualSelectionSegment::default();
        let mut rectangles =
            vec![ViemVisualSelectionRectangle::default(); selection.rectangle_count as usize];
        assert_eq!(
            unsafe {
                viem_core_view_copy_visual_selection(
                    core.handle,
                    view,
                    &selection.identity,
                    &mut segment,
                    1,
                    rectangles.as_mut_ptr(),
                    rectangles.len() as u64,
                    &mut ViemVisualSelectionInfo::default(),
                )
            },
            ViemStatus::Ok
        );
        assert_eq!(segment.text_start, 0);
        assert_eq!(segment.text_end, source.len() as u64);
        assert_eq!(
            unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout) },
            ViemStatus::Ok
        );
        assert_eq!(selection.identity.layout, layout.identity);
        assert!(rectangles.iter().all(
            |rectangle| rectangle.row_index < layout.row_count && rectangle.segment_index == 0
        ));
        assert!(rectangles
            .iter()
            .any(|rectangle| rectangle.rect.width > 0.0));
    }

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn native_ffi_history_is_mode_independent_and_finalizes_insert_grouping() {
    let core = create_core(b"base", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *context);

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(outcome.mode, VIEM_MODE_INSERT);
    for byte in [b"x".as_slice(), b"y".as_slice()] {
        assert_eq!(
            unsafe {
                test_send_text(
                    core.handle,
                    view,
                    byte.as_ptr(),
                    byte.len() as u64,
                    &mut outcome,
                )
            },
            ViemStatus::Ok
        );
    }
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b"xybase"
    );

    assert_eq!(
        unsafe { viem_core_view_undo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.command_status, VIEM_COMMAND_STATUS_COMPLETE);
    assert_eq!(outcome.mode, VIEM_MODE_NORMAL);
    assert_ne!(outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    assert_ne!(outcome.flags & VIEM_OUTCOME_MODE_CHANGED, 0);
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b"base",
        "one native undo removes the complete open Insert unit"
    );

    assert_eq!(
        unsafe { viem_core_view_redo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.mode, VIEM_MODE_NORMAL);
    assert_eq!(outcome.cursor_utf8_offset, 2);
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b"xybase"
    );

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'v' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(outcome.mode, VIEM_MODE_VISUAL_CHARACTER);
    assert_eq!(
        unsafe { viem_core_view_undo(core.handle, view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.mode, VIEM_MODE_NORMAL);
    assert_ne!(outcome.flags & VIEM_OUTCOME_MODE_CHANGED, 0);
    let mut presentation = ViemViewPresentation::default();
    assert_eq!(
        unsafe { viem_core_view_presentation(core.handle, view, &mut presentation) },
        ViemStatus::Ok
    );
    assert_eq!(
        presentation.flags & VIEM_VIEW_PRESENTATION_HAS_VISUAL_ANCHOR,
        0
    );
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b"base"
    );

    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn viewport_origin_api_is_identity_bound_bounded_and_atomic() {
    let source = (0..2_000)
        .map(|line| format!("WWWWWWWWWWWWWWWW line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let core = create_core(source.as_bytes(), ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let provider = provider(
        (&mut *context as *mut FakeProviderContext).cast(),
        fake_shape_batch,
    );
    let options = ViemViewOptions {
        width: 40.0,
        height: 32.0,
        ..ViemViewOptions::default()
    };
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &provider, &mut view, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, view, 0, &mut outcome) },
        ViemStatus::Ok
    );

    let mut state = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 0.0);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_HAS_LAYOUT, 0);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_TOP_EXACT, 0);
    assert_eq!(state.document_revision, outcome.document_revision);
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_TOP_EXACT, 0);
    assert!(state.maximum_top > options.height);
    assert_eq!(state.layout_revision, outcome.layout_revision);
    assert_eq!(
        state.configuration_generation,
        outcome.configuration_generation
    );
    assert_eq!(
        state.measurement_environment_id,
        outcome.measurement_environment_id
    );
    assert_eq!(state.metrics_generation, outcome.metrics_generation);
    assert!(state.document_id != 0);

    let layout_revision = outcome.layout_revision;
    let configuration_generation = outcome.configuration_generation;
    let shape_calls = context.shape_calls;
    let request = ViemViewportOrigin {
        left: 40.0,
        expected_document_id: state.document_id,
        expected_document_revision: state.document_revision,
        expected_layout_revision: state.layout_revision,
        expected_configuration_generation: state.configuration_generation,
        expected_measurement_environment_id: state.measurement_environment_id,
        expected_metrics_generation: state.metrics_generation,
        ..ViemViewportOrigin::default()
    };
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &request, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_LAYOUT_CHANGED, 0);
    assert_eq!(outcome.layout_revision, layout_revision);
    assert_eq!(outcome.configuration_generation, configuration_generation);
    assert_eq!(context.shape_calls, shape_calls);
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 40.0);

    for invalid in [
        ViemViewportOrigin {
            flags: 1 << 31,
            left: 60.0,
            ..request
        },
        ViemViewportOrigin {
            left: f32::NAN,
            ..request
        },
        ViemViewportOrigin {
            flags: VIEM_VIEWPORT_ORIGIN_HAS_TOP,
            left: 60.0,
            top: f32::INFINITY,
            ..request
        },
    ] {
        assert_eq!(
            unsafe {
                viem_core_view_set_viewport_origin(core.handle, view, &invalid, &mut outcome)
            },
            ViemStatus::InvalidArgument
        );
        assert_eq!(
            unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
            ViemStatus::Ok
        );
        assert_eq!(state.left, 40.0);
    }

    let vertical = ViemViewportOrigin {
        flags: VIEM_VIEWPORT_ORIGIN_HAS_TOP,
        left: 60.0,
        top: 14_000.0,
        ..request
    };
    let shaped_bytes = context.shaped_bytes;
    context.minimum_request_start = u64::MAX;
    context.maximum_request_end = 0;
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &vertical, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_LAYOUT_CHANGED, 0);
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 60.0);
    assert!(state.top > 10_000.0);
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_TOP_EXACT, 0);
    assert!(context.minimum_request_start > 1_000);
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_TOP_EXACT, 0);
    assert!(state.maximum_top > state.top);
    assert!(context.maximum_request_end < source.len() as u64);
    assert!(context.shaped_bytes - shaped_bytes < 10_000);

    let mut layout_info = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout_info) },
        ViemStatus::Ok
    );
    assert!(layout_info.coverage_hard_line_start > 500);
    assert!(layout_info.coverage_hard_line_end - layout_info.coverage_hard_line_start < 100);
    assert!(layout_info.coverage_y_start <= state.top);
    assert!(state.top + options.height <= layout_info.coverage_y_end);

    let after_down = state;
    outcome = ViemCoreOutcome {
        flags: u32::MAX,
        ..ViemCoreOutcome::default()
    };
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &vertical, &mut outcome) },
        ViemStatus::StaleRevision
    );
    assert_eq!(outcome, ViemCoreOutcome::default());
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(
        state, after_down,
        "a stale request changes neither axis nor layout"
    );

    let request_from_state =
        |state: ViemViewportState, left: f32, top: f32| ViemViewportOrigin {
            flags: VIEM_VIEWPORT_ORIGIN_HAS_TOP,
            left,
            top,
            expected_document_id: state.document_id,
            expected_document_revision: state.document_revision,
            expected_layout_revision: state.layout_revision,
            expected_configuration_generation: state.configuration_generation,
            expected_measurement_environment_id: state.measurement_environment_id,
            expected_metrics_generation: state.metrics_generation,
        };
    let upward = request_from_state(state, 20.0, 1_000.0);
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &upward, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 20.0);
    assert!(state.top < after_down.top);

    let bottom = request_from_state(state, 30.0, f32::MAX);
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &bottom, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 30.0);
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout_info) },
        ViemStatus::Ok
    );
    assert_eq!(layout_info.coverage_hard_line_end, 2_000);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_TOP_EXACT, 0);
    assert_eq!(state.maximum_top, state.top);
    assert_eq!(
        state.top,
        (layout_info.coverage_y_end - options.height).max(layout_info.coverage_y_start)
    );

    let top = request_from_state(state, 10.0, -100.0);
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &top, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 10.0);
    assert_eq!(state.top, 0.0);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_TOP_EXACT, 0);

    let before_failure = state;
    context.fail_next = Some(ViemStatus::ProviderFailure);
    context.repeat_failure = true; // Neither requested nor default typography is available.
    let failed = request_from_state(state, 70.0, 5_000.0);
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &failed, &mut outcome) },
        ViemStatus::ProviderFailure
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(
        state, before_failure,
        "provider failure publishes no staged state"
    );

    #[repr(C, align(8))]
    struct OverlapStorage([u8; 128]);
    let mut overlap = OverlapStorage([0; 128]);
    let overlap_request = overlap.0.as_mut_ptr().cast::<ViemViewportOrigin>();
    unsafe { overlap_request.write(request) };
    assert_eq!(
        unsafe {
            viem_core_view_set_viewport_origin(
                core.handle,
                view,
                overlap_request,
                overlap_request.cast(),
            )
        },
        ViemStatus::InvalidArgument
    );

    context.metrics_generation += 1;
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_HAS_LAYOUT, 0);
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_TOP_EXACT, 0);
    assert_eq!(state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_TOP_EXACT, 0);
    assert_eq!(state.maximum_top, state.top, "stale height is not a scrollbar extent");
    assert_eq!(
        state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_LEFT_EXACT,
        0,
        "stale width is not advertised as an exact clamp"
    );
    assert_eq!(state.metrics_generation, 2);
    let unavailable_state = state;
    assert_eq!(
        unsafe { viem_core_view_set_viewport_origin(core.handle, view, &failed, &mut outcome) },
        ViemStatus::LayoutUnavailable
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state, unavailable_state);

    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, view, 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut state) },
        ViemStatus::Ok
    );
    assert_eq!(state.left, 0.0);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_WRAP, 0);
    assert_ne!(state.flags & VIEM_VIEWPORT_STATE_MAXIMUM_LEFT_EXACT, 0);
    assert!(state.maximum_left > 0.0, "an unbreakable word overflows while wrapping");

    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, ptr::null_mut()) },
        ViemStatus::NullPointer
    );
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn provider_key_utf8_pointer_and_enum_failures_are_rejected_without_state_change() {
    let core = create_core(b"text", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = (&mut *context as *mut FakeProviderContext).cast();
    let options = ViemViewOptions::default();
    let mut view = 99;
    let mut outcome = ViemCoreOutcome::default();

    let mut invalid_provider = provider(context_pointer, fake_shape_batch);
    invalid_provider.abi_version = 0;
    assert_eq!(
        unsafe {
            viem_core_view_add(
                core.handle,
                &options,
                &invalid_provider,
                &mut view,
                &mut outcome,
            )
        },
        ViemStatus::InvalidProvider
    );
    assert_eq!(view, 0);

    invalid_provider = provider(context_pointer, fake_shape_batch);
    for version in [0, 1, 2, VIEM_TEXT_MEASUREMENT_PROVIDER_ABI_VERSION + 1] {
        invalid_provider.abi_version = version;
        assert_eq!(
            unsafe {
                viem_core_view_add(
                    core.handle,
                    &options,
                    &invalid_provider,
                    &mut view,
                    &mut outcome,
                )
            },
            ViemStatus::InvalidProvider
        );

    }

    for missing_retain in [true, false] {
        invalid_provider = provider(context_pointer, fake_shape_batch);
        if missing_retain { invalid_provider.retain_render_runs = None; }
        else { invalid_provider.release_render_runs = None; }
        assert_eq!(unsafe { viem_core_view_add(core.handle, &options, &invalid_provider,
            &mut view, &mut outcome) }, ViemStatus::InvalidProvider);
        assert_eq!(view, 0);
    }

    invalid_provider = provider(context_pointer, fake_shape_batch);
    invalid_provider.threading = 99;
    assert_eq!(
        unsafe {
            viem_core_view_add(
                core.handle,
                &options,
                &invalid_provider,
                &mut view,
                &mut outcome,
            )
        },
        ViemStatus::InvalidProvider
    );

    let malformed = provider(context_pointer, malformed_shape_batch);
    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &malformed, &mut view, &mut outcome,) },
        ViemStatus::ProviderFailure
    );
    assert_eq!(view, 0);

    let valid = provider(context_pointer, fake_shape_batch);
    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &valid, &mut view, &mut outcome,) },
        ViemStatus::Ok
    );
    assert_eq!(
        view, 2,
        "failed provider layout burned view 1 without reuse"
    );

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_ESCAPE, 'x' as u32),
                &mut outcome,
            )
        },
        ViemStatus::InvalidKey
    );
    assert_eq!(outcome.mode, 0);
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 0x11_0000),
                &mut outcome,
            )
        },
        ViemStatus::InvalidKey
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, [0xff].as_ptr(), 1, &mut outcome) },
        ViemStatus::InvalidUtf8
    );
    assert_eq!(
        unsafe { viem_core_view_set_wrap(core.handle, view, 2, &mut outcome) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { viem_core_view_resize(core.handle, view, f32::NAN, 10.0, &mut outcome) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, ptr::null(), 1, &mut outcome) },
        ViemStatus::NullPointer
    );
    assert_eq!(
        unsafe { viem_core_view_state(core.handle, view, ptr::null_mut()) },
        ViemStatus::NullPointer
    );
}

#[test]
fn provider_crossing_cluster_and_unstable_context_contract_are_explicit() {
    let mut source = vec![b'x'; 4095];
    source.extend_from_slice(b"fitail");
    let core = create_core(&source, ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = (&mut *context as *mut FakeProviderContext).cast();
    let options = ViemViewOptions {
        width: 100_000.0,
        height: 100.0,
        ..ViemViewOptions::default()
    };
    let mut view = 0;
    let mut outcome = ViemCoreOutcome::default();
    let current = provider(context_pointer, fake_shape_batch);

    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &current, &mut view, &mut outcome) },
        ViemStatus::Ok
    );
    assert!(context.saw_crossing_cluster_tail);
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);

    let declining = provider(context_pointer, unstable_context_shape_batch);
    assert_eq!(
        unsafe { viem_core_view_add(core.handle, &options, &declining, &mut view, &mut outcome,) },
        ViemStatus::UnstableShapingContext
    );
    assert_eq!(view, 0, "a declined batch must not install a view/layout");
}

#[test]
fn core_handles_are_final_and_never_reused() {
    let mut first = create_core(b"one", ViemDocumentOptions::default());
    let first_handle = first.handle;
    assert_eq!(viem_core_destroy(first_handle), ViemStatus::Ok);
    first.handle = 0;
    assert_eq!(viem_core_destroy(first_handle), ViemStatus::InvalidHandle);
    let second = create_core(b"two", ViemDocumentOptions::default());
    assert_ne!(first_handle, second.handle);
    let mut revision = 99;
    assert_eq!(
        unsafe { viem_core_revision(first_handle, &mut revision) },
        ViemStatus::InvalidHandle
    );
    assert_eq!(revision, 0);
    let mut outcome = ViemCoreOutcome { flags: u32::MAX, ..Default::default() };
    assert_eq!(
        unsafe { test_send_text(first_handle, 1, b"x".as_ptr(), 1, &mut outcome) },
        ViemStatus::InvalidHandle,
        "input cannot revive a destroyed core"
    );
    assert_eq!(outcome, ViemCoreOutcome::default());
}

#[test]
fn busy_destroy_preserves_provider_lifetime_until_successful_retry() {
    let mut core = create_core(b"provider lifetime", ViemDocumentOptions::default());
    let first_handle = core.handle;
    let gate = Arc::new(CallbackGate::default());
    let mut context = Box::new(BlockingProviderContext {
        provider: FakeProviderContext::new(first_handle),
        gate: Arc::clone(&gate),
    });
    let context_address = (&mut *context as *mut BlockingProviderContext) as usize;

    let worker = std::thread::spawn(move || {
        let mut provider = provider(context_address as *mut c_void, blocking_shape_batch);
        provider.metrics_generation = Some(blocking_metrics_generation);
        let mut view = 0;
        let mut outcome = ViemCoreOutcome::default();
        let status = unsafe {
            viem_core_view_add(
                first_handle,
                &ViemViewOptions::default(),
                &provider,
                &mut view,
                &mut outcome,
            )
        };
        (status, view)
    });

    gate.wait_until_entered();
    assert_eq!(
        viem_core_destroy(first_handle),
        ViemStatus::CoreBusy,
        "an active provider callback keeps the checked-out core alive"
    );
    assert_eq!(
        viem_core_destroy(first_handle),
        ViemStatus::CoreBusy,
        "a failed destroy must retain the handle for a later retry"
    );

    gate.release();
    let (status, view) = worker.join().unwrap();
    assert_eq!(status, ViemStatus::Ok);
    assert_ne!(view, 0);
    assert!(context.provider.shape_calls > 0);
    assert_eq!(
        context.provider.reentrant_status,
        ViemStatus::CoreBusy as u32
    );

    assert_eq!(viem_core_destroy(first_handle), ViemStatus::Ok);
    core.handle = 0;
    drop(context);
    assert_eq!(viem_core_destroy(first_handle), ViemStatus::InvalidHandle);

    let replacement = create_core(b"replacement", ViemDocumentOptions::default());
    assert_ne!(
        replacement.handle, first_handle,
        "a successfully destroyed core handle must never be reused"
    );
}

#[test]
fn native_composition_commit_is_one_exact_undo_unit() {
    let mut core = create_core(b"", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = &mut *context as *mut FakeProviderContext;
    let (view, mut outcome) = add_test_view(&core, context_pointer);

    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, view, b"a".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 1);
    assert_eq!(outcome.cursor_utf8_offset, 1);

    let begin = ViemCompositionBegin {
        document_revision: 1,
        replacement_start: 1,
        replacement_end: 1,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_COMPOSITION_CHANGES, 0);
    assert_eq!(outcome.document_revision, 1);

    let update_text = "e\u{301}".as_bytes();
    let update = ViemCompositionUpdate {
        document_revision: 1,
        marked_text: utf8_slice(update_text),
        selected_start: update_text.len() as u64,
        selected_end: update_text.len() as u64,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_update(core.handle, view, &update, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 1, "marked text is an overlay");

    let committed_text = "é".as_bytes();
    let commit = ViemCompositionCommit {
        document_revision: 1,
        committed_text: utf8_slice(committed_text),
    };
    assert_eq!(
        unsafe { viem_core_view_composition_commit(core.handle, view, &commit, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 2);
    assert_eq!(outcome.cursor_utf8_offset, 3);
    assert_ne!(outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_POSITION_MAP, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 2),
        "aé".as_bytes()
    );

    assert_eq!(
        unsafe {
            test_send_key(core.handle, view, &key(VIEM_KEY_ESCAPE, 0), &mut outcome)
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'u' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b"a"
    );
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                view,
                &key(VIEM_KEY_CHARACTER, 'u' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_formatted_utf8,
            &core,
            outcome.document_revision,
        ),
        b""
    );
    core.revision = outcome.document_revision;
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn composition_overlay_reads_are_exact_revision_tagged_and_source_nonmutating() {
    let core = create_core(b"hello", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = &mut *context as *mut FakeProviderContext;
    let (view, mut outcome) = add_test_view(&core, context_pointer);

    let mut inactive = ViemCompositionOverlayInfo::default();
    assert_eq!(
        unsafe { viem_core_view_composition_overlay_info(core.handle, view, &mut inactive) },
        ViemStatus::Ok
    );
    assert_eq!(inactive.flags & VIEM_COMPOSITION_OVERLAY_ACTIVE, 0);

    let begin = ViemCompositionBegin {
        document_revision: 0,
        replacement_start: 1,
        replacement_end: 4,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    let marked = "é界".as_bytes();
    let update = ViemCompositionUpdate {
        document_revision: 0,
        marked_text: utf8_slice(marked),
        selected_start: "é".len() as u64,
        selected_end: marked.len() as u64,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_update(core.handle, view, &update, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"hello",
        "queryable marked text remains a disposable projection"
    );

    let mut layout = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut layout) },
        ViemStatus::Ok
    );
    assert_eq!(layout.cluster_count, 4, "the displayed text is hé界o");
    assert_ne!(outcome.flags & VIEM_OUTCOME_HAS_LAYOUT, 0);
    assert_eq!(outcome.layout_revision, layout.identity.layout_revision);
    let mut viewport = ViemViewportState::default();
    assert_eq!(
        unsafe { viem_core_view_viewport_state(core.handle, view, &mut viewport) },
        ViemStatus::Ok
    );
    assert_ne!(viewport.flags & VIEM_VIEWPORT_STATE_HAS_LAYOUT, 0);
    assert_eq!(viewport.layout_revision, layout.identity.layout_revision);

    let mut info = ViemCompositionOverlayInfo::default();
    assert_eq!(
        unsafe { viem_core_view_composition_overlay_info(core.handle, view, &mut info) },
        ViemStatus::Ok
    );
    assert_ne!(info.flags & VIEM_COMPOSITION_OVERLAY_ACTIVE, 0);
    assert_eq!(info.identity.view_id, view);
    assert_eq!(info.identity.document_revision, 0);
    assert_eq!(info.identity.generation, 1);
    assert_eq!(info.utf8_length, "hé界o".len() as u64);
    assert_eq!((info.replacement_start, info.replacement_end), (1, 4));
    assert_eq!(
        (info.marked_start, info.marked_end),
        (1, 1 + marked.len() as u64)
    );
    assert_eq!(
        (info.selected_start, info.selected_end),
        (1 + "é".len() as u64, 1 + marked.len() as u64)
    );

    let request = ViemCompositionOverlayUtf8Range {
        identity: info.identity,
        start: 0,
        end: info.utf8_length,
    };
    let mut required = u64::MAX;
    assert_eq!(
        unsafe {
            viem_core_view_copy_composition_utf8_range(
                core.handle,
                view,
                &request,
                ptr::null_mut(),
                0,
                &mut required,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(required, info.utf8_length);
    let mut bytes = vec![0; required as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_composition_utf8_range(
                core.handle,
                view,
                &request,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut required,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(bytes, "hé界o".as_bytes());

    let split_scalar = ViemCompositionOverlayUtf8Range {
        start: 2,
        end: 3,
        ..request
    };
    assert_eq!(
        unsafe {
            viem_core_view_copy_composition_utf8_range(
                core.handle,
                view,
                &split_scalar,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut required,
            )
        },
        ViemStatus::InvalidUtf8Boundary
    );
    assert_eq!(required, 0, "failed reads clear their byte count first");

    let next_marked = "X".as_bytes();
    let next_update = ViemCompositionUpdate {
        marked_text: utf8_slice(next_marked),
        selected_start: 1,
        selected_end: 1,
        ..update
    };
    assert_eq!(
        unsafe { viem_core_view_composition_update(core.handle, view, &next_update, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe {
            viem_core_view_copy_composition_utf8_range(
                core.handle,
                view,
                &request,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut required,
            )
        },
        ViemStatus::StaleRevision,
        "a previous marked-text generation must never be read as current"
    );
    assert_eq!(required, 0);

    let cancel = ViemCompositionCancel {
        document_revision: 0,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_cancel(core.handle, view, &cancel, &mut outcome) },
        ViemStatus::Ok
    );
    let mut cancelled = ViemCompositionOverlayInfo::default();
    assert_eq!(
        unsafe { viem_core_view_composition_overlay_info(core.handle, view, &mut cancelled) },
        ViemStatus::Ok
    );
    assert_eq!(cancelled.flags & VIEM_COMPOSITION_OVERLAY_ACTIVE, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"hello"
    );
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn composition_cancel_and_invalid_or_stale_updates_are_source_atomic() {
    let mut core = create_core(b"hello", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = &mut *context as *mut FakeProviderContext;
    let (view, mut outcome) = add_test_view(&core, context_pointer);
    let begin = ViemCompositionBegin {
        document_revision: 0,
        replacement_start: 1,
        replacement_end: 4,
    };
    let inverted_begin = ViemCompositionBegin {
        replacement_start: 4,
        replacement_end: 1,
        ..begin
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_begin(core.handle, view, &inverted_begin, &mut outcome)
        },
        ViemStatus::InvalidRange
    );
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, ptr::null(), &mut outcome) },
        ViemStatus::NullPointer
    );
    let aliased = &mut outcome as *mut ViemCoreOutcome;
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, aliased.cast(), aliased) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    let marked = "é".as_bytes();
    let valid_update = ViemCompositionUpdate {
        document_revision: 0,
        marked_text: utf8_slice(marked),
        selected_start: 2,
        selected_end: 2,
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &valid_update, &mut outcome)
        },
        ViemStatus::Ok
    );

    let split_update = ViemCompositionUpdate {
        selected_start: 1,
        selected_end: 1,
        ..valid_update
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &split_update, &mut outcome)
        },
        ViemStatus::NotGraphemeBoundary
    );
    let out_of_range_update = ViemCompositionUpdate {
        selected_start: 3,
        selected_end: 3,
        ..valid_update
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &out_of_range_update, &mut outcome)
        },
        ViemStatus::InvalidRange
    );
    let invalid_utf8 = [0xff];
    let malformed_update = ViemCompositionUpdate {
        marked_text: utf8_slice(&invalid_utf8),
        selected_start: 0,
        selected_end: 0,
        ..valid_update
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &malformed_update, &mut outcome)
        },
        ViemStatus::InvalidUtf8
    );
    let null_text_update = ViemCompositionUpdate {
        marked_text: ViemUtf8Slice {
            data: ptr::null(),
            length: 1,
        },
        selected_start: 0,
        selected_end: 0,
        ..valid_update
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &null_text_update, &mut outcome)
        },
        ViemStatus::NullPointer
    );
    let invalid_commit = ViemCompositionCommit {
        document_revision: 0,
        committed_text: utf8_slice(&invalid_utf8),
    };
    assert_eq!(
        unsafe {
            viem_core_view_composition_commit(core.handle, view, &invalid_commit, &mut outcome)
        },
        ViemStatus::InvalidUtf8
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"hello"
    );
    let cancel = ViemCompositionCancel {
        document_revision: 0,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_cancel(core.handle, view, &cancel, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"hello"
    );

    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    let (writer, _) = add_test_view(&core, context_pointer);
    assert_eq!(
        unsafe {
            test_send_key(
                core.handle,
                writer,
                &key(VIEM_KEY_CHARACTER, 'i' as u32),
                &mut outcome,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { test_send_text(core.handle, writer, b"X".as_ptr(), 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 1);
    let source_after_other_view_edit = copy_core_bytes(
        viem_core_copy_source_bytes,
        &core,
        outcome.document_revision,
    );
    assert_eq!(source_after_other_view_edit, b"Xhello");
    assert_eq!(
        unsafe {
            viem_core_view_composition_update(core.handle, view, &valid_update, &mut outcome)
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 1),
        source_after_other_view_edit
    );
    core.revision = 1;
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    assert_eq!(viem_core_view_remove(core.handle, writer), ViemStatus::Ok);
}

#[test]
fn latin1_unrepresentable_composition_commit_is_typed_and_non_destructive() {
    let core = create_core(
        b"caf\xe9",
        ViemDocumentOptions {
            encoding: VIEM_ENCODING_LATIN1,
            ..ViemDocumentOptions::default()
        },
    );
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let context_pointer = &mut *context as *mut FakeProviderContext;
    let (view, mut outcome) = add_test_view(&core, context_pointer);
    let begin = ViemCompositionBegin {
        document_revision: 0,
        replacement_start: "café".len() as u64,
        replacement_end: "café".len() as u64,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    let emoji = "😀".as_bytes();
    let commit = ViemCompositionCommit {
        document_revision: 0,
        committed_text: utf8_slice(emoji),
    };
    assert_eq!(
        unsafe { viem_core_view_composition_commit(core.handle, view, &commit, &mut outcome) },
        ViemStatus::UnrepresentableCharacter
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"caf\xe9"
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_formatted_utf8, &core, 0),
        "café".as_bytes()
    );
    let cancel = ViemCompositionCancel {
        document_revision: 0,
    };
    assert_eq!(
        unsafe { viem_core_view_composition_cancel(core.handle, view, &cancel, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn checked_line_mode_and_location_queries_are_view_local_and_do_not_edit() {
    let core = create_core(b"abcdef\nsecond", ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *provider);
    let (second, _) = add_test_view(&core, &mut *provider);
    let (mut mode, mut fixed) = (99, 99);
    assert_eq!(
        unsafe { viem_core_view_line_mode(core.handle, view, &mut mode, &mut fixed) },
        ViemStatus::Ok
    );
    assert_eq!((mode, fixed), (0, 0));
    let mut location = ViemViewLineLocation::default();
    assert_eq!(
        unsafe { viem_core_view_line_location(core.handle, view, &mut location) },
        ViemStatus::Ok
    );
    assert_eq!(
        (
            location.line,
            location.column,
            location.hard_line,
            location.fragment
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(
        location.flags,
        VIEM_LINE_LOCATION_GLOBAL_LINE_EXACT | VIEM_LINE_LOCATION_FRAGMENT_EXACT
    );
    assert_eq!(location.mode, viem_core::command::LineMode::PhysicalSource as u32,
        "status coordinates use physical source lines even while commands use visual rows");
    assert_eq!(
        unsafe { viem_core_view_set_line_mode(core.handle, view, 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_line_mode(core.handle, second, &mut mode, &mut fixed) },
        ViemStatus::Ok
    );
    assert_eq!(mode, 0);
    assert_eq!(
        unsafe { viem_core_view_line_mode(core.handle, second, &mut mode, ptr::null_mut()) },
        ViemStatus::NullPointer
    );
    assert_eq!(
        unsafe { viem_core_view_line_location(core.handle, view, &mut location) },
        ViemStatus::Ok
    );
    assert_eq!(location.mode, 1);
    let revision = document_state(&core).document_revision;
    assert_eq!(
        unsafe { viem_core_view_set_line_mode(core.handle, view, 77, &mut outcome) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { viem_core_view_line_location(core.handle, u64::MAX, &mut location) },
        ViemStatus::InvalidView
    );
    assert_eq!(
        unsafe { viem_core_view_line_location(core.handle, view, ptr::null_mut()) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(document_state(&core).document_revision, revision);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, revision),
        b"abcdef\nsecond"
    );
}

#[test]
fn code_views_report_a_fixed_physical_line_mode_and_reject_visual_rows() {
    let core = create_core(b"abc\ndef\n", ViemDocumentOptions { format: VIEM_FORMAT_CODE, ..ViemDocumentOptions::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, &mut *provider);
    let (mut mode, mut fixed) = (99, 99);
    assert_eq!(
        unsafe { viem_core_view_line_mode(core.handle, view, &mut mode, &mut fixed) },
        ViemStatus::Ok
    );
    assert_eq!((mode, fixed), (1, 1));
    assert_eq!(
        unsafe { viem_core_view_set_line_mode(core.handle, view, 0, &mut outcome) },
        ViemStatus::UnsupportedOperation
    );
    assert_eq!(
        unsafe { viem_core_view_set_line_mode(core.handle, view, 1, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_line_mode(core.handle, view, &mut mode, &mut fixed) },
        ViemStatus::Ok
    );
    assert_eq!((mode, fixed), (1, 1));
}

#[test]
fn readonly_and_recovered_flags_are_exact_buffer_policies_and_save_clears_recovery() {
    let core = create_core(b"recovered", ViemDocumentOptions::default());
    let initial = document_state(&core);
    assert_eq!(
        viem_core_set_read_only(
            core.handle,
            initial.document_id,
            initial.document_revision,
            2
        ),
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        viem_core_set_read_only(
            core.handle,
            initial.document_id + 1,
            initial.document_revision,
            1
        ),
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        viem_core_mark_recovered(
            core.handle,
            initial.document_id,
            initial.document_revision + 1
        ),
        ViemStatus::StaleRevision
    );
    assert_eq!(document_state(&core), initial);
    assert_eq!(
        viem_core_set_read_only(
            core.handle,
            initial.document_id,
            initial.document_revision,
            1
        ),
        ViemStatus::Ok
    );
    let readonly = document_state(&core);
    assert_eq!(readonly.document_revision, initial.document_revision);
    assert_eq!(readonly.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_ne!(readonly.flags & VIEM_DOCUMENT_STATE_READ_ONLY, 0);
    assert_eq!(
        viem_core_mark_recovered(core.handle, initial.document_id, initial.document_revision),
        ViemStatus::Ok
    );
    let recovered = document_state(&core);
    assert_ne!(recovered.flags & VIEM_DOCUMENT_STATE_IS_DIRTY, 0);
    assert_ne!(recovered.flags & VIEM_DOCUMENT_STATE_RECOVERED, 0);
    assert_eq!(recovered.flags & VIEM_DOCUMENT_STATE_CAN_UNDO, 0);
    let saved = ViemMarkSaved {
        document_id: initial.document_id,
        document_revision: initial.document_revision,
    };
    assert_eq!(
        unsafe { viem_core_mark_saved(core.handle, &saved) },
        ViemStatus::Ok
    );
    let result = document_state(&core);
    assert_eq!(
        result.flags & (VIEM_DOCUMENT_STATE_IS_DIRTY | VIEM_DOCUMENT_STATE_RECOVERED),
        0
    );
    assert_ne!(result.flags & VIEM_DOCUMENT_STATE_READ_ONLY, 0);
    assert_eq!(
        copy_core_bytes(
            viem_core_copy_source_bytes,
            &core,
            initial.document_revision
        ),
        b"recovered"
    );
}

#[test]
fn readonly_ex_error_has_a_distinct_abi_status_and_no_host_write_effect() {
    let core = create_core(b"Text", ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *provider);
    let state = document_state(&core);
    assert_eq!(
        viem_core_set_read_only(core.handle, state.document_id, state.document_revision, 1),
        ViemStatus::Ok
    );
    host_chars(&core, view, ":w");
    let (status, outcome, effects) = host_key(&core, view, key(VIEM_KEY_ENTER, 0), &[]);
    assert_eq!(status, ViemStatus::Ok);
    assert_eq!(outcome.command_status, VIEM_COMMAND_STATUS_READ_ONLY);
    assert_ne!(effects, 0);
    let diagnostic = copy_effect_batch(effects);
    assert_eq!(diagnostic.ex_requests.len(), 1);
    assert_eq!(diagnostic.ex_requests[0].kind, VIEM_EX_FRONTEND_MESSAGE);
    assert!(diagnostic
        .text(diagnostic.ex_requests[0].text)
        .contains("E45"));
    assert!(diagnostic.clipboard_writes.is_empty());
    assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok);
    host_chars(&core, view, ":w!");
    let (status, outcome, effects) = host_key(&core, view, key(VIEM_KEY_ENTER, 0), &[]);
    assert_eq!(status, ViemStatus::Ok);
    assert_eq!(outcome.command_status, VIEM_COMMAND_STATUS_COMPLETE);
    assert_ne!(effects, 0);
    assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok);
}

#[test]
fn ranged_source_export_preserves_delimiters_and_rejects_stale_identity() {
    let core = create_core(
        b"first\r\n\r\n**second**\r\n\r\nlast",
        ViemDocumentOptions {
            format: VIEM_FORMAT_MARKDOWN,
            ..ViemDocumentOptions::default()
        },
    );
    let state = document_state(&core);
    let mut required = 0;
    let mut complete = 99;
    assert_eq!(
        unsafe {
            viem_core_copy_source_range_bytes(
                core.handle,
                state.document_id,
                state.document_revision,
                9,
                23,
                ptr::null_mut(),
                0,
                &mut required,
                &mut complete,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(required, b"**second**\r\n\r\n".len() as u64);
    assert_eq!(complete, 0);
    let mut bytes = vec![0; required as usize];
    assert_eq!(
        unsafe {
            viem_core_copy_source_range_bytes(
                core.handle,
                state.document_id,
                state.document_revision,
                9,
                23,
                bytes.as_mut_ptr(),
                bytes.len() as u64,
                &mut required,
                &mut complete,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(bytes, b"**second**\r\n\r\n");
    assert_eq!(
        unsafe {
            viem_core_copy_source_range_bytes(
                core.handle,
                state.document_id + 1,
                state.document_revision,
                9,
                23,
                ptr::null_mut(),
                0,
                &mut required,
                &mut complete,
            )
        },
        ViemStatus::InvalidArgument
    );
    assert_eq!(
        unsafe {
            viem_core_copy_source_range_bytes(
                core.handle,
                state.document_id,
                state.document_revision + 1,
                9,
                23,
                ptr::null_mut(),
                0,
                &mut required,
                &mut complete,
            )
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(
        unsafe {
            viem_core_copy_source_range_bytes(
                core.handle,
                state.document_id,
                state.document_revision,
                23,
                9,
                ptr::null_mut(),
                0,
                &mut required,
                &mut complete,
            )
        },
        ViemStatus::InvalidArgument
    );
    assert_eq!(document_state(&core), state);
}

#[test]
fn current_core_replacement_checks_graphemes_and_payloads_before_mutating_source() {
    let source = "ae\u{301}z";
    let core = create_core(source.as_bytes(), ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, provider.as_mut());
    let begin = ViemCompositionBegin {
        document_revision: 0,
        replacement_start: 1,
        replacement_end: 4,
    };
    for (start, end, expected) in [
        (2, 2, ViemStatus::NotGraphemeBoundary),
        (4, 1, ViemStatus::InvalidRange),
    ] {
        let invalid = ViemCompositionBegin {
            replacement_start: start,
            replacement_end: end,
            ..begin
        };
        assert_eq!(
            unsafe { viem_core_view_composition_begin(core.handle, view, &invalid, &mut outcome) },
            expected
        );
        assert_eq!(
            copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
            source.as_bytes()
        );
    }
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::Ok
    );
    for (text, expected) in [
        (utf8_slice(&[0xff]), ViemStatus::InvalidUtf8),
        (
            ViemUtf8Slice {
                data: ptr::null(),
                length: 1,
            },
            ViemStatus::NullPointer,
        ),
    ] {
        let invalid = ViemCompositionCommit {
            document_revision: 0,
            committed_text: text,
        };
        assert_eq!(
            unsafe { viem_core_view_composition_commit(core.handle, view, &invalid, &mut outcome) },
            expected
        );
        assert_eq!(
            copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
            source.as_bytes()
        );
    }
    let valid = ViemCompositionCommit {
        document_revision: 0,
        committed_text: utf8_slice("ø".as_bytes()),
    };
    assert_eq!(
        unsafe { viem_core_view_composition_commit(core.handle, view, &valid, &mut outcome) },
        ViemStatus::Ok
    );
    assert_eq!(outcome.document_revision, 1);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 1),
        "aøz".as_bytes()
    );
    assert_eq!(
        unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) },
        ViemStatus::StaleRevision
    );
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 1),
        "aøz".as_bytes()
    );
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

#[test]
fn middle_click_uses_the_insertion_hit_and_rejects_stale_layout() {
    let core = create_core(b"abc", ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, mut outcome) = add_test_view(&core, provider.as_mut());
    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(unsafe { viem_core_view_layout_snapshot_info(core.handle, view, &mut info) }, ViemStatus::Ok);
    let caret = ViemLayoutCaretRequest {
        identity: info.identity, text_offset: 1, affinity: VIEM_BOUNDARY_AFFINITY_DOWNSTREAM,
    };
    let mut geometry = ViemLayoutCaretGeometry::default();
    assert_eq!(unsafe { viem_core_view_caret_geometry(core.handle, view, &caret, &mut geometry) }, ViemStatus::Ok);
    let target = ViemLayoutHitTestRequest {
        identity: info.identity, flags: 0, x: geometry.rect.x, y: geometry.rect.y + geometry.rect.height / 2.0,
    };
    let payload = clipboard_payload(b"!");
    let entry = ViemClipboardTurnEntry {
        target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        flags: VIEM_CLIPBOARD_TURN_HAS_READ,
        generation: 1,
        payload: payload.0,
    };
    let clipboard = ViemCommandTurnContext {
        clipboards: &entry,
        clipboard_count: 1,
        ..ViemCommandTurnContext::default()
    };
    let mut effects = 0;
    assert_eq!(unsafe {
        viem_core_view_paste_at_pointer(core.handle, view, &target, &clipboard, &mut outcome, &mut effects)
    }, ViemStatus::Ok);
    assert_eq!(outcome.mode, VIEM_MODE_NORMAL);
    assert_ne!(outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED, 0);
    assert_eq!(effects, 0);
    let revision = outcome.document_revision;
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, revision), b"a!bc");
    assert_eq!(unsafe {
        viem_core_view_paste_at_pointer(core.handle, view, &target, &clipboard, &mut outcome, &mut effects)
    }, ViemStatus::StaleRevision);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, revision), b"a!bc");
}

#[test]
fn clipboard_payload_rejects_invalid_utf8_and_overlapping_outputs() {
    let mut handle = u64::MAX;
    let empty = utf8_slice(b"");
    assert_eq!(
        unsafe { viem_clipboard_payload_create(utf8_slice(&[0xff]), empty, &mut handle) },
        ViemStatus::InvalidUtf8
    );
    assert_eq!(handle, 0);
    let alias = ViemUtf8Slice {
        data: (&handle as *const u64).cast(),
        length: 1,
    };
    for (text, fragment) in [(alias, empty), (empty, alias)] {
        assert_eq!(
            unsafe { viem_clipboard_payload_create(text, fragment, &mut handle) },
            ViemStatus::InvalidArgument
        );
    }
}

#[test]
fn current_host_context_checks_targets_counts_and_nested_output_aliases() {
    let core = create_core(b"text", ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let payload = clipboard_payload(b"clipboard");
    let entry = ViemClipboardTurnEntry {
        target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        flags: VIEM_CLIPBOARD_TURN_HAS_READ,
        generation: 1,
        payload: payload.0,
    };
    let (status, _, effects) = host_key(
        &core,
        view,
        key(VIEM_KEY_CHARACTER, 'x' as u32),
        &[entry, entry],
    );
    assert_eq!(status, ViemStatus::InvalidArgument);
    assert_eq!(effects, 0);
    for count in [3, u64::MAX] {
        // Invalid counts must be rejected before following the null array.
        let context = ViemCommandTurnContext {
            clipboard_count: count,
            ..ViemCommandTurnContext::default()
        };
        let mut outcome = ViemCoreOutcome::default();
        let mut effects = u64::MAX;
        assert_eq!(
            unsafe {
                viem_core_view_send_text_with_host_context(
                    core.handle,
                    view,
                    b"x".as_ptr(),
                    1,
                    &context,
                    &mut outcome,
                    &mut effects,
                )
            },
            ViemStatus::InvalidArgument
        );
        assert_eq!(effects, 0);
    }
    {
        let mut outcome = ViemCoreOutcome::default();
        let context = ViemCommandTurnContext {
            clipboards: (&outcome as *const ViemCoreOutcome).cast(),
            clipboard_count: 1,
            ..ViemCommandTurnContext::default()
        };
        let mut effects = 0;
        assert_eq!(
            unsafe {
                viem_core_view_send_key_with_host_context(
                    core.handle,
                    view,
                    &key(VIEM_KEY_CHARACTER, 'x' as u32),
                    &context,
                    &mut outcome,
                    &mut effects,
                )
            },
            ViemStatus::InvalidArgument
        );
        assert_eq!(effects, 0);
    }
    assert_eq!(document_state(&core).document_revision, 0);
    assert_eq!(
        copy_core_bytes(viem_core_copy_source_bytes, &core, 0),
        b"text"
    );
    assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
}

/// The caret's meaning is exported, not re-derived by a frontend. A drawing
/// layer that picked a character from the cursor offset plus the boundary
/// affinity drew Normal mode's block one grapheme early after `$`.
#[test]
fn view_presentation_exports_what_the_caret_occupies() {
    let core = create_core("abcde\u{301}\nnext".as_bytes(), ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *context);
    let mut outcome = ViemCoreOutcome::default();
    let mut presentation = ViemViewPresentation::default();
    let read = |presentation: &mut ViemViewPresentation| {
        assert_eq!(
            unsafe { viem_core_view_presentation(core.handle, view, presentation) },
            ViemStatus::Ok
        );
    };
    read(&mut presentation);
    assert_eq!(presentation.caret_shape, VIEM_CARET_SHAPE_CELL);
    assert_eq!(presentation.caret_utf8_start, 0);
    assert_eq!(presentation.caret_utf8_end, 1);

    for input in [key(VIEM_KEY_CHARACTER, '$' as u32), key(VIEM_KEY_END, 0)] {
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, '0' as u32), &mut outcome) },
            ViemStatus::Ok
        );
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, &mut outcome) },
            ViemStatus::Ok
        );
        read(&mut presentation);
        // The model keeps its upstream boundary affinity, and the exported
        // cell still covers the last grapheme rather than the one before it.
        assert_eq!(presentation.cursor_affinity, VIEM_BOUNDARY_AFFINITY_UPSTREAM);
        assert_eq!(presentation.caret_shape, VIEM_CARET_SHAPE_CELL);
        assert_eq!(presentation.caret_utf8_start, presentation.cursor_utf8_offset);
        assert_eq!(presentation.caret_utf8_start, 4);
        assert_eq!(presentation.caret_utf8_end, 7, "the combining cluster is whole");
    }

    // Insert mode addresses the gap before that grapheme.
    assert_eq!(
        unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, 'i' as u32), &mut outcome) },
        ViemStatus::Ok
    );
    read(&mut presentation);
    assert_eq!(presentation.mode, VIEM_MODE_INSERT);
    assert_eq!(presentation.caret_shape, VIEM_CARET_SHAPE_BOUNDARY);
    assert_eq!(presentation.caret_utf8_start, 4);
    assert_eq!(presentation.caret_utf8_end, presentation.caret_utf8_start);
}

#[test]
fn view_presentation_preserves_pending_vim_input_for_native_accelerators() {
    let core = create_core(b"first\nsecond", ViemDocumentOptions::default());
    let mut context = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, &mut *context);
    let mut outcome = ViemCoreOutcome::default();
    let send = |input: ViemKeyInput, outcome: &mut ViemCoreOutcome| {
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, outcome) },
            ViemStatus::Ok
        );
    };
    let pending = || {
        let mut presentation = ViemViewPresentation::default();
        assert_eq!(
            unsafe { viem_core_view_presentation(core.handle, view, &mut presentation) },
            ViemStatus::Ok
        );
        presentation.flags & VIEM_VIEW_PRESENTATION_COMMAND_INPUT_PENDING != 0
    };
    let character = |value| key(VIEM_KEY_CHARACTER, value as u32);
    let control = |value| key(VIEM_KEY_CONTROL_CHARACTER, value as u32);
    assert!(!pending());
    for inputs in [
        vec![character('2')],
        vec![character('"')],
        vec![character('"'), character('a')],
        vec![character('d')],
        vec![character('g')],
        vec![character('f')],
        vec![control('w')],
        vec![character('i'), control('g')],
        vec![character('i'), control('o')],
        vec![character('i'), control('q')],
        vec![character(':')],
        vec![character(':'), control('r')],
    ] {
        for input in inputs {
            send(input, &mut outcome);
        }
        assert!(pending(), "pending grammar must own the next input");
        send(key(VIEM_KEY_ESCAPE, 0), &mut outcome);
        // Escape ends literal-next input first; a second Escape can finish Insert.
        send(key(VIEM_KEY_ESCAPE, 0), &mut outcome);
        assert!(!pending(), "cancelled grammar must release native accelerators");
    }
    // Counts and explicit registers consumed by an Insert command are settled
    // typing state, so formatting remains available while that Insert continues.
    for prefix in ["3i", "\"ai"] {
        for value in prefix.chars() {
            send(character(value), &mut outcome);
        }
        assert!(!pending(), "settled {prefix:?} must allow native formatting");
        send(key(VIEM_KEY_ESCAPE, 0), &mut outcome);
    }
    // A partial mapping owns input even when its first key is a complete motion.
    for value in ":nnoremap jj h".chars() {
        send(character(value), &mut outcome);
    }
    send(key(VIEM_KEY_ENTER, 0), &mut outcome);
    assert!(!pending());
    send(character('j'), &mut outcome);
    assert!(pending());
    send(character('j'), &mut outcome);
    assert!(!pending());
}

#[test]
fn link_destination_ffi_checks_snapshot_boundaries_and_output_aliases() {
    let core = create_core("[café](https://example.com/é) tail".as_bytes(), ViemDocumentOptions {
        format: VIEM_FORMAT_MARKDOWN,
        ..ViemDocumentOptions::default()
    });
    let state = document_state(&core);
    let mut required = 0;
    let mut found = 0;
    let query = |offset, revision, output, capacity, required, found| unsafe {
        viem_core_copy_link_destination(core.handle, state.document_id, revision,
            offset, output, capacity, required, found)
    };
    assert_eq!(query(0, core.revision, ptr::null_mut(), 0, &mut required, &mut found), ViemStatus::BufferTooSmall);
    assert_eq!(found, 1);
    let mut bytes = vec![0; required as usize];
    assert_eq!(query(0, core.revision, bytes.as_mut_ptr(), bytes.len() as u64, &mut required, &mut found), ViemStatus::Ok);
    assert_eq!(String::from_utf8(bytes).unwrap(), "https://example.com/é");
    assert_eq!(query(5, core.revision, ptr::null_mut(), 0, &mut required, &mut found), ViemStatus::Ok);
    assert_eq!((required, found), (0, 0));
    assert_eq!(query(4, core.revision, ptr::null_mut(), 0, &mut required, &mut found), ViemStatus::NotGraphemeBoundary);
    assert_eq!(query(0, core.revision + 1, ptr::null_mut(), 0, &mut required, &mut found), ViemStatus::StaleRevision);
    let alias = &mut required as *mut u64;
    assert_eq!(query(0, core.revision, alias.cast(), 8, alias, &mut found), ViemStatus::InvalidArgument);
    assert_eq!(query(0, core.revision, ptr::null_mut(), 0, ptr::null_mut(), &mut found), ViemStatus::NullPointer);
    assert_eq!(unsafe { viem_core_copy_link_destination(core.handle, state.document_id + 1,
        core.revision, 0, ptr::null_mut(), 0, &mut required, &mut found) }, ViemStatus::InvalidArgument);
}

#[test]
fn document_mode_request_checks_inputs_aliases_stale_revisions_and_source() {
    let original = b"**First**\r\n\r\nSecond";
    let core = create_core(original, ViemDocumentOptions::default());
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let before = document_state(&core);
    let request = ViemSetDocumentMode {
        mode: VIEM_DOCUMENT_MODE_MARKDOWN,
        document_id: before.document_id,
        document_revision: before.document_revision,
    };
    let call = |request: &ViemSetDocumentMode, language: &[u8]| {
        let mut outcome = ViemCoreOutcome::default();
        let mut effects = 0;
        let status = unsafe { viem_core_view_set_document_mode_with_effects(core.handle, view, request,
            language.as_ptr(), language.len() as u64, &mut outcome, &mut effects) };
        if effects != 0 { assert_eq!(viem_effect_batch_release(effects), ViemStatus::Ok); }
        status
    };
    for invalid in [
        ViemSetDocumentMode { mode: 99, ..request },
    ] {
        assert_eq!(call(&invalid, b""), ViemStatus::InvalidArgument);
        assert_eq!(document_state(&core), before);
    }
    assert_eq!(call(&request, b"rust"), ViemStatus::InvalidArgument);
    let code_request = ViemSetDocumentMode { mode: VIEM_DOCUMENT_MODE_CODE, ..request };
    assert_eq!(call(&code_request, &[0xff]), ViemStatus::InvalidUtf8);
    let mut outcome = ViemCoreOutcome::default();
    let mut effects = 99;
    let alias = (&mut outcome as *mut ViemCoreOutcome).cast::<u8>();
    assert_eq!(unsafe { viem_core_view_set_document_mode_with_effects(core.handle, view, &code_request,
        alias, 4, &mut outcome, &mut effects) }, ViemStatus::InvalidArgument);
    assert_eq!(effects, 99);
    assert_eq!(document_state(&core), before);
    assert_eq!(call(&request, b""), ViemStatus::Ok);
    let after = document_state(&core);
    assert_eq!(after.format, VIEM_FORMAT_MARKDOWN);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, after.document_revision), original);
    assert_eq!(call(&request, b""), ViemStatus::StaleRevision);
    assert_eq!(call(&code_request, b""), ViemStatus::StaleRevision);
    assert_eq!(document_state(&core), after);
    let code_request = ViemSetDocumentMode { document_revision: after.document_revision, ..code_request };
    assert_eq!(call(&code_request, b""), ViemStatus::Ok);
    let code = document_state(&core);
    assert_eq!(code.format, VIEM_FORMAT_CODE);
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, code.document_revision), original);
}

#[test]
fn link_popup_ffi_exports_selection_seed_and_rejects_stale_authoring() {
    let core = create_core(b"selected", ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let mut outcome = ViemCoreOutcome::default();
    for ch in "v$".chars() { assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, ch as u32), &mut outcome) }, ViemStatus::Ok); }
    let mut selection = ViemLogicalSelectionIdentity::default();
    assert_eq!(unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) }, ViemStatus::Ok);
    let mut required = 0;
    assert_eq!(unsafe { viem_core_view_copy_link_context(core.handle, view, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    let mut bytes = vec![0; required as usize];
    assert_eq!(unsafe { viem_core_view_copy_link_context(core.handle, view, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    let context: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(context["text"], "selected");
    assert_eq!(context["canInsert"], true);
    assert!(context["link"].is_null());
    let text = ViemUtf8Slice { data: b"selected".as_ptr(), length: 8 };
    let destination = ViemUtf8Slice { data: b"target.md".as_ptr(), length: 9 };
    assert_eq!(unsafe { viem_core_view_edit_link(core.handle, view, &selection, 0, 0, 0, text, destination, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_view_edit_link(core.handle, view, &selection, 0, 0, 0, text, destination, &mut outcome) }, ViemStatus::StaleRevision);
}

#[test]
fn heading_picker_ffi_checks_revision_identity_and_output_regions() {
    let core = create_core(b"# Target\n\n# Target", ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() });
    let state = document_state(&core);
    let mut required = 0;
    assert_eq!(unsafe { viem_core_copy_link_headings(core.handle, state.document_id, state.document_revision,
        ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    let mut bytes = vec![0; required as usize];
    assert_eq!(unsafe { viem_core_copy_link_headings(core.handle, state.document_id, state.document_revision,
        bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    let headings: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(headings["headings"][1]["destination"], "#target-1");
    assert_eq!(headings["truncated"], false);
    assert_eq!(unsafe { viem_core_copy_link_headings(core.handle, state.document_id + 1, state.document_revision,
        ptr::null_mut(), 0, &mut required) }, ViemStatus::InvalidArgument);
    assert_eq!(unsafe { viem_core_copy_link_headings(core.handle, state.document_id, state.document_revision + 1,
        ptr::null_mut(), 0, &mut required) }, ViemStatus::StaleRevision);
    assert_eq!(unsafe { viem_core_copy_link_headings(core.handle, state.document_id, state.document_revision,
        (&mut required as *mut u64).cast(), 8, &mut required) }, ViemStatus::InvalidArgument);
    assert_eq!(document_state(&core), state);
}

#[test]
fn image_popup_ffi_exports_selection_seed_and_rejects_stale_authoring() {
    let core = create_core(b"selected", ViemDocumentOptions { format: VIEM_FORMAT_MARKDOWN, ..Default::default() });
    let mut provider = Box::new(FakeProviderContext::new(core.handle));
    let (view, _) = add_test_view(&core, provider.as_mut());
    let mut outcome = ViemCoreOutcome::default();
    for ch in "v$".chars() { assert_eq!(unsafe { test_send_key(core.handle, view, &key(VIEM_KEY_CHARACTER, ch as u32), &mut outcome) }, ViemStatus::Ok); }
    let mut selection = ViemLogicalSelectionIdentity::default();
    assert_eq!(unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) }, ViemStatus::Ok);
    let mut required = 0;
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    let mut bytes = vec![0; required as usize];
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    let context: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(context["text"], "selected");
    assert_eq!(context["canInsert"], true);
    assert!(context["image"].is_null());
    let text = ViemUtf8Slice { data: b"selected".as_ptr(), length: 8 };
    let destination = ViemUtf8Slice { data: b"image.png".as_ptr(), length: 9 };
    assert_eq!(unsafe { viem_core_view_edit_image(core.handle, view, &selection, 0, 0, 0, text, destination, 320, 180, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_view_edit_image(core.handle, view, &selection, 0, 0, 0, text, destination, 320, 180, &mut outcome) }, ViemStatus::StaleRevision);
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    let mut bytes = vec![0; required as usize];
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    let context: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(context["image"]["width"], 320);
    assert_eq!(context["image"]["height"], 180);
    assert_eq!(unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) }, ViemStatus::Ok);
    let image_end = context["image"]["end"].as_u64().unwrap();
    assert_eq!(unsafe { viem_core_view_edit_image(core.handle, view, &selection, 1, 0, image_end, text, destination, 0, 0, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
    let mut bytes = vec![0; required as usize];
    assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
    let context: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(context["image"]["width"].is_null());
    assert!(context["image"]["height"].is_null());
}

#[test]
fn image_popup_ffi_identifies_forward_and_reversed_native_image_selections() {
    let source = b"A![cat](image.png)B";
    for format in [VIEM_FORMAT_MARKDOWN] {
        for reversed in [false, true] {
            let core = create_core(source, ViemDocumentOptions { format, ..Default::default() });
            let mut provider = Box::new(FakeProviderContext::new(core.handle));
            let (view, _) = add_test_view(&core, provider.as_mut());
            let revision = document_state(&core).document_revision;
            let mut outcome = ViemCoreOutcome::default();
            assert_eq!(unsafe { test_send_text(core.handle, view, b"i".as_ptr(), 1, &mut outcome) }, ViemStatus::Ok);
            let start = 1;
            let end = if format == VIEM_FORMAT_MARKDOWN { 4 } else { (source.len() - 1) as u64 };
            let place = ViemPlaceCursor {
                document_revision: revision,
                text_offset: if reversed { end } else { start },
                affinity: if reversed { VIEM_BOUNDARY_AFFINITY_UPSTREAM } else { VIEM_BOUNDARY_AFFINITY_DOWNSTREAM },
                ..Default::default()
            };
            assert_eq!(unsafe { viem_core_view_place_cursor(core.handle, view, &place, &mut outcome) }, ViemStatus::Ok);
            let extend = ViemPlaceCursor {
                flags: VIEM_PLACE_CURSOR_EXTEND_SELECTION,
                text_offset: if reversed { start } else { end },
                affinity: if reversed { VIEM_BOUNDARY_AFFINITY_DOWNSTREAM } else { VIEM_BOUNDARY_AFFINITY_UPSTREAM },
                ..place
            };
            assert_eq!(unsafe { viem_core_view_place_cursor(core.handle, view, &extend, &mut outcome) }, ViemStatus::Ok);
            let mut selection = ViemLogicalSelectionIdentity::default();
            assert_eq!(unsafe { viem_core_view_list_selection(core.handle, view, &mut selection) }, ViemStatus::Ok);
            assert_eq!((selection.text_start, selection.text_end), (start, end));
            assert_eq!(outcome.cursor_utf8_offset, if reversed { start } else { end });
            let mut required = 0;
            assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, ptr::null_mut(), 0, &mut required) }, ViemStatus::BufferTooSmall);
            let mut bytes = vec![0; required as usize];
            assert_eq!(unsafe { viem_core_view_copy_image_context(core.handle, view, bytes.as_mut_ptr(), bytes.len() as u64, &mut required) }, ViemStatus::Ok);
            let context: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(context["image"]["start"], start);
            assert_eq!(context["image"]["end"], end);
            assert_eq!(context["image"]["text"], "cat");
            assert_eq!(context["image"]["destination"], "image.png");
            assert_eq!(context["canInsert"], false);
            assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, revision), source);
        }
    }
}

#[test]
fn composition_replacing_selection_exports_only_overlay_selection_until_cancel() {
    for format in [VIEM_FORMAT_PLAIN_TEXT, VIEM_FORMAT_CODE, VIEM_FORMAT_MARKDOWN] {
        let source = b"First paragraph.\nSecond line.";
        let core = create_core(source, ViemDocumentOptions { format, encoding: VIEM_ENCODING_LATIN1, ..ViemDocumentOptions::default() });
        let mut context = Box::new(FakeProviderContext::new(core.handle));
        let (view, mut outcome) = add_test_view(&core, &mut *context);
        let document = document_state(&core).document_id;
        assert_eq!(unsafe { viem_core_view_select_all(core.handle, view, document, 0, &mut outcome) }, ViemStatus::Ok);
        let mut original = ViemVisualSelectionInfo::default();
        assert_eq!(unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut original) }, ViemStatus::Ok);
        assert_eq!(original.segment_count, 1);
        let formatted = copy_core_bytes(viem_core_copy_formatted_utf8, &core, 0);
        let begin = ViemCompositionBegin { document_revision: 0, replacement_start: 0, replacement_end: formatted.len() as u64 };
        assert_eq!(unsafe { viem_core_view_composition_begin(core.handle, view, &begin, &mut outcome) }, ViemStatus::Ok);
        let marked = "ほん".as_bytes();
        let update = ViemCompositionUpdate { document_revision: 0, marked_text: utf8_slice(marked), selected_start: marked.len() as u64, selected_end: marked.len() as u64 };
        assert_eq!(unsafe { viem_core_view_composition_update(core.handle, view, &update, &mut outcome) }, ViemStatus::Ok);
        let mut selection = ViemVisualSelectionInfo::default();
        assert_eq!(unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut selection) }, ViemStatus::Ok, "format={format}");
        assert_eq!(selection.identity.kind, VIEM_VISUAL_SELECTION_KIND_NONE);
        assert_eq!(selection.rectangle_count, 0);
        if format == VIEM_FORMAT_PLAIN_TEXT || format == VIEM_FORMAT_CODE {
            let commit = ViemCompositionCommit { document_revision: 0, committed_text: utf8_slice(marked) };
            assert_eq!(unsafe { viem_core_view_composition_commit(core.handle, view, &commit, &mut outcome) }, ViemStatus::UnrepresentableCharacter);
            assert_eq!(unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut selection) }, ViemStatus::Ok);
            assert_eq!(selection.identity.kind, VIEM_VISUAL_SELECTION_KIND_NONE);
        }
        let cancel = ViemCompositionCancel { document_revision: 0 };
        assert_eq!(unsafe { viem_core_view_composition_cancel(core.handle, view, &cancel, &mut outcome) }, ViemStatus::Ok);
        assert_eq!(unsafe { viem_core_view_visual_selection_info(core.handle, view, &mut selection) }, ViemStatus::Ok);
        assert_eq!(selection.segment_count, original.segment_count);
        assert_eq!(selection.rectangle_count, original.rectangle_count);
        assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &core, 0), source);
        assert_eq!(viem_core_view_remove(core.handle, view), ViemStatus::Ok);
    }
}

fn send_characters(core: &TestCore, view: ViemViewId, characters: &str) {
    let mut outcome = ViemCoreOutcome::default();
    for character in characters.chars() {
        let input = key(VIEM_KEY_CHARACTER, character as u32);
        assert_eq!(
            unsafe { test_send_key(core.handle, view, &input, &mut outcome) },
            ViemStatus::Ok
        );
    }
}

#[test]
fn registers_are_shared_by_every_buffer_and_outlive_the_buffer_that_wrote_them() {
    // A named register keeps this independent of concurrently running tests,
    // whose deletions publish only the unnamed, small and numbered slots.
    let first = create_core(b"shared line\n", ViemDocumentOptions::default());
    let mut first_provider = Box::new(FakeProviderContext::new(first.handle));
    let (first_view, _) = add_test_view(&first, &mut *first_provider);
    let second = create_core(b"second\n", ViemDocumentOptions::default());
    let mut second_provider = Box::new(FakeProviderContext::new(second.handle));
    let (second_view, _) = add_test_view(&second, &mut *second_provider);

    send_characters(&first, first_view, "\"kyy");
    send_characters(&second, second_view, "\"kp");
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &second, document_state(&second).document_revision), b"second\nshared line\n");

    assert_eq!(viem_core_view_remove(first.handle, first_view), ViemStatus::Ok);
    drop(first);
    let third = create_core(b"third\n", ViemDocumentOptions::default());
    let mut third_provider = Box::new(FakeProviderContext::new(third.handle));
    let (third_view, _) = add_test_view(&third, &mut *third_provider);
    send_characters(&third, third_view, "\"kP");
    assert_eq!(copy_core_bytes(viem_core_copy_source_bytes, &third, document_state(&third).document_revision), b"shared line\nthird\n");
    assert_eq!(viem_core_view_remove(second.handle, second_view), ViemStatus::Ok);
    assert_eq!(viem_core_view_remove(third.handle, third_view), ViemStatus::Ok);
}
