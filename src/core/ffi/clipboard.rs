//! A host may provide decoded payloads or supply its shared clipboard on
//! first use. A turn owns its snapshots across retries and reentrant work.
use super::*;
use crate::command::clipboard::SharedClipboardReader;

pub type ViemClipboardPayloadHandle = u64;

/// One clipboard snapshot/capability for an input turn, with an optional shared payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViemClipboardTurnEntry {
    pub flags: u32,
    pub target: u32,
    pub generation: u64,
    pub payload: ViemClipboardPayloadHandle,
}

pub type ViemReadClipboardCallback =
    unsafe extern "C" fn(context: *mut c_void, generation: *mut u64) -> ViemClipboardPayloadHandle;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViemCommandTurnContext {
    pub clipboards: *const ViemClipboardTurnEntry,
    pub clipboard_count: u64,
    pub read_shared: Option<ViemReadClipboardCallback>,
    pub reader_context: *mut c_void,
}

// Keep the only strong reader reference in the calling FFI frame. Neither
// a retained command checkpoint nor a worker can use the host pointer later.
type Turn = (ClipboardCommandContext, Option<Arc<SharedClipboardReader>>);

fn parse_clipboard_target(value: u32) -> Result<ClipboardTarget, ViemStatus> {
    match value {
        VIEM_CLIPBOARD_TARGET_CLIPBOARD => Ok(ClipboardTarget::Clipboard),
        VIEM_CLIPBOARD_TARGET_PRIMARY => Ok(ClipboardTarget::Primary),
        _ => Err(ViemStatus::InvalidArgument),
    }
}

pub(super) unsafe fn read_command_turn_context(
    pointer: *const ViemCommandTurnContext,
    forbidden_outputs: &[(usize, usize)],
) -> Result<Turn, ViemStatus> {
    let region = typed_pointer_region(pointer, 1)?;
    if forbidden_outputs
        .iter()
        .any(|output| regions_overlap(region, *output))
    {
        return Err(ViemStatus::InvalidArgument);
    }
    let context = unsafe { pointer.read() };
    if context.clipboard_count > 2 {
        return Err(ViemStatus::InvalidArgument);
    }
    let entries_region = typed_pointer_region(context.clipboards, context.clipboard_count)?;
    if forbidden_outputs
        .iter()
        .any(|output| regions_overlap(entries_region, *output))
    {
        return Err(ViemStatus::InvalidArgument);
    }
    let entries = if context.clipboard_count == 0 {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(context.clipboards, context.clipboard_count as usize) }
    };
    if entries.len() == 2 && entries[0].target == entries[1].target {
        return Err(ViemStatus::InvalidArgument);
    }

    let mut result = ClipboardCommandContext::new();
    let mut payloads = None;
    for entry in entries {
        if entry.flags & !(VIEM_CLIPBOARD_TURN_HAS_READ | VIEM_CLIPBOARD_TURN_WRITABLE) != 0 {
            return Err(ViemStatus::InvalidArgument);
        }
        let target = parse_clipboard_target(entry.target)?;
        if entry.flags & VIEM_CLIPBOARD_TURN_HAS_READ != 0 {
            if context.read_shared.is_some() {
                return Err(ViemStatus::InvalidArgument);
            }
            if payloads.is_none() {
                payloads = Some(registry().lock().map_err(|_| ViemStatus::InternalError)?);
            }
            let content = payloads
                .as_ref()
                .unwrap()
                .payloads
                .get(&entry.payload)
                .ok_or(ViemStatus::InvalidHandle)?;
            result = result.with_read(ClipboardSnapshot::new(
                target,
                ClipboardGeneration(entry.generation),
                Arc::clone(content),
            ));
        } else if entry.generation != 0 || entry.payload != 0 {
            return Err(ViemStatus::InvalidArgument);
        }
        if entry.flags & VIEM_CLIPBOARD_TURN_WRITABLE != 0 {
            result = result.with_write(target);
        }
    }
    drop(payloads);
    let Some(read) = context.read_shared else {
        return Ok((result, None));
    };
    let address = context.reader_context as usize;
    let reader: Arc<SharedClipboardReader> = Arc::new(move || {
        let mut generation = 0;
        // SAFETY: SharedRead only upgrades the weak reader on the calling
        // thread, while this synchronous turn still owns the strong reference.
        let payload = unsafe { read(address as *mut c_void, &mut generation) };
        if payload == 0 {
            return None;
        }
        Some((ClipboardGeneration(generation), take_payload(payload).ok()?))
    });
    Ok((result.with_shared_reader(&reader), Some(reader)))
}

struct PayloadRegistry {
    next_handle: ViemClipboardPayloadHandle,
    payloads: HashMap<ViemClipboardPayloadHandle, Arc<ClipboardContent>>,
}

fn registry() -> &'static Mutex<PayloadRegistry> {
    static PAYLOADS: OnceLock<Mutex<PayloadRegistry>> = OnceLock::new();
    PAYLOADS.get_or_init(|| {
        Mutex::new(PayloadRegistry {
            next_handle: 1,
            payloads: HashMap::new(),
        })
    })
}

/// Copy a native clipboard capture. Invalid private data falls back to plain text.
/// # Safety
/// Both input slices must be readable and disjoint from the aligned writable output.
#[no_mangle]
pub unsafe extern "C" fn viem_clipboard_payload_create(
    plain_text: ViemUtf8Slice,
    fragment_json: ViemUtf8Slice,
    out_payload: *mut ViemClipboardPayloadHandle,
) -> ViemStatus {
    ffi_boundary(|| {
        let output = typed_pointer_region(out_payload, 1)?;
        for input in [plain_text, fragment_json] {
            if regions_overlap(typed_pointer_region(input.data, input.length)?, output) {
                return Err(ViemStatus::InvalidArgument);
            }
        }
        unsafe { out_payload.write(0) };
        let text = str::from_utf8(unsafe { input_bytes(plain_text.data, plain_text.length)? })
            .map_err(|_| ViemStatus::InvalidUtf8)?;
        let bytes = unsafe { input_bytes(fragment_json.data, fragment_json.length)? };
        let register = if bytes.is_empty() {
            None
        } else {
            str::from_utf8(bytes)
                .ok()
                .and_then(|json| crate::document::ClipboardFragment::from_json(json, text).ok())
                .and_then(|fragment| {
                    crate::command::RegisterValue::from_clipboard_fragment(fragment).ok()
                })
        };
        let content = Arc::new(
            ClipboardContent::try_new(text, register)
                .unwrap_or_else(|_| ClipboardContent::from_plain_text(text)),
        );

        let mut registry = registry().lock().map_err(|_| ViemStatus::InternalError)?;
        let handle = registry.next_handle;
        if handle == 0 {
            return Err(ViemStatus::ResourceExhausted);
        }
        registry.next_handle = handle.checked_add(1).unwrap_or(0);
        registry.payloads.insert(handle, content);
        drop(registry);
        unsafe { out_payload.write(handle) };
        Ok(())
    })
}

fn take_payload(handle: ViemClipboardPayloadHandle) -> Result<Arc<ClipboardContent>, ViemStatus> {
    registry()
        .lock()
        .map_err(|_| ViemStatus::InternalError)?
        .payloads
        .remove(&handle)
        .ok_or(ViemStatus::InvalidHandle)
}

#[no_mangle]
pub extern "C" fn viem_clipboard_payload_release(handle: ViemClipboardPayloadHandle) -> ViemStatus {
    ffi_boundary(|| take_payload(handle).map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Provider {
        calls: usize,
        payload: u64,
        unavailable: bool,
    }

    unsafe extern "C" fn read_shared(data: *mut c_void, generation: *mut u64) -> u64 {
        let provider = unsafe { &mut *data.cast::<Provider>() };
        provider.calls += 1;
        if provider.unavailable {
            return 0;
        }
        unsafe {
            generation.write(7);
            viem_clipboard_payload_create(
                ffi_utf8_slice("fresh"),
                ViemUtf8Slice::default(),
                &mut provider.payload,
            );
        }
        provider.payload
    }

    #[test]
    fn shared_clipboard_is_captured_once_on_demand_and_expires_with_the_turn() {
        let mut provider = Provider::default();
        let context = ViemCommandTurnContext {
            reader_context: std::ptr::from_mut(&mut provider).cast(),
            read_shared: Some(read_shared),
            ..Default::default()
        };
        let capture = || unsafe { read_command_turn_context(&context, &[]) }.unwrap();
        let (unused, scope) = capture();
        let pending = unused.clone();
        assert!(
            std::thread::spawn(move || pending.read(ClipboardTarget::Clipboard).is_none())
                .join()
                .unwrap()
        );
        drop(scope);
        assert!(unused.read(ClipboardTarget::Clipboard).is_none());
        assert_eq!(provider.calls, 0);

        let (turn, scope) = capture();
        let retry = turn.clone();
        let primary = turn.read(ClipboardTarget::Primary).unwrap();
        assert_eq!(primary.generation(), ClipboardGeneration(7));
        let clipboard = retry.read(ClipboardTarget::Clipboard).unwrap();
        assert_eq!(provider.calls, 1);
        assert!(std::ptr::eq(primary.content(), clipboard.content()));
        drop(scope);
        assert_eq!(
            viem_clipboard_payload_release(provider.payload),
            ViemStatus::InvalidHandle
        );
        assert_eq!(clipboard.content().plain_text(), "fresh");

        provider.unavailable = true;
        let (missing, _scope) = capture();
        assert!(missing.read(ClipboardTarget::Clipboard).is_none());
        assert!(missing.read(ClipboardTarget::Primary).is_none());
        assert_eq!(provider.calls, 2);
    }

    #[test]
    fn inconsistent_private_clipboard_image_falls_back_to_supplied_plain_text() {
        let document = Document::from_bytes(
            b"before ![cat](cat.png) after".to_vec(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let fragment = document.clipboard_fragment(7..10).unwrap();
        let mut payload = 0;
        let text = "\u{fffc}";
        assert_eq!(
            unsafe {
                viem_clipboard_payload_create(
                    ffi_utf8_slice(text),
                    ffi_utf8_slice(fragment.json()),
                    &mut payload,
                )
            },
            ViemStatus::Ok
        );
        let content = take_payload(payload).unwrap();
        assert_eq!(content.plain_text(), text);
        assert!(content.portable_register().is_none());
    }

    #[test]
    fn clipboard_turns_share_one_capture_and_keep_independent_capabilities() {
        let mut text = String::from("old");
        let mut payload = 0;
        assert_eq!(
            unsafe {
                viem_clipboard_payload_create(
                    ffi_utf8_slice(&text),
                    ffi_utf8_slice("bad json"),
                    &mut payload,
                )
            },
            ViemStatus::Ok
        );
        text.clear();

        let entries = [
            ViemClipboardTurnEntry {
                target: VIEM_CLIPBOARD_TARGET_CLIPBOARD,
                flags: VIEM_CLIPBOARD_TURN_HAS_READ,
                generation: 1,
                payload,
            },
            ViemClipboardTurnEntry {
                target: VIEM_CLIPBOARD_TARGET_PRIMARY,
                flags: VIEM_CLIPBOARD_TURN_HAS_READ | VIEM_CLIPBOARD_TURN_WRITABLE,
                generation: 2,
                payload,
            },
        ];
        let context = ViemCommandTurnContext {
            clipboards: entries.as_ptr(),
            clipboard_count: 2,
            ..ViemCommandTurnContext::default()
        };
        let capture = || unsafe { read_command_turn_context(&context, &[]) };
        let (first, _) = capture().unwrap();
        let (next, _) = capture().unwrap();
        assert_eq!(viem_clipboard_payload_release(payload), ViemStatus::Ok);
        assert!(matches!(capture(), Err(ViemStatus::InvalidHandle)));

        let clipboard = first.read(ClipboardTarget::Clipboard).unwrap();
        let primary = first.read(ClipboardTarget::Primary).unwrap();
        assert_eq!(clipboard.generation(), ClipboardGeneration(1));
        assert_eq!(primary.generation(), ClipboardGeneration(2));
        assert!(!first.can_write(ClipboardTarget::Clipboard));
        assert!(first.can_write(ClipboardTarget::Primary));
        assert_eq!(clipboard.content().plain_text(), "old");
        assert!(std::ptr::eq(clipboard.content(), primary.content()));
        assert!(std::ptr::eq(
            clipboard.content(),
            next.read(ClipboardTarget::Clipboard).unwrap().content()
        ));
    }
}
