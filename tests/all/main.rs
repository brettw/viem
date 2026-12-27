//! Every integration test, compiled as one test binary.
//!
//! Each file in `tests/` used to be its own crate and executable, and each of
//! those linked the whole core library and the Tree-sitter grammars. Keeping
//! the files as modules of one crate links them once. Cargo only builds
//! top-level files in `tests/` as separate binaries, so the modules live in
//! this subdirectory. Run one file's tests with a module filter, for example
//! `cargo test --test all hard_line_reflow::`.

mod application_theme;
mod architecture_boundaries;
mod audit_document_regressions;
mod audit_rich_boundaries;
mod autoselect;
mod base_paragraph_root;
mod captured_replacements;
mod caret_target;
mod carriage_return_representability;
mod checkbox_surface;
mod clipboard_import;
mod code_syntax;
mod code_syntax_ffi;
mod command_layout_viewport;
mod command_prompt_editing;
mod command_rich_boundary_actions;
mod comment_editing;
mod composition_typing_style;
mod container_parity;
mod core_acceptance;
mod delimiter_matching;
mod edit_boundary_matrix;
mod empty_markdown_list_input;
mod encoding_lossless;
mod eof_motion_semantics;
mod ex_address_regions;
mod ex_checktime;
mod ex_file_commands;
mod ex_global_addresses;
mod ex_goto;
mod ex_hard_line_semantics;
mod ex_history;
mod ex_misc;
mod ex_persistence_bridge;
mod ex_sort;
mod ffi_core_surface;
mod ffi_selection_options;
mod ffi_surface;
mod filename_completion;
mod first_party_line_breaks;
mod format_conversion;
mod format_encoding_escapes;
mod format_switch_caret_affinity;
mod format_switch_performance;
mod format_switch_positions;
mod formatted_payloads;
mod formatting_actions;
mod formatting_presentation_work;
mod fuzz_markdown_edits;
mod fuzz_regressions;
mod fuzz_shift_layout;
mod hard_line_reflow;
mod hard_line_transfers;
mod history_model;
mod history_restoration_retention;
mod history_retention;
mod incremental_match_style;
mod indent_anchor_index;
mod inline_properties;
mod input_assistance;
mod input_layout_atomicity;
mod input_quote_context;
mod layout_cache_bounds;
mod layout_direction;
mod layout_jobs;
mod layout_list_decorations;
mod line_ending_open_policy;
mod line_numbers;
mod link_edit_verification;
mod links;
mod list_continuation_backspace;
mod list_indentation;
mod manual_completion;
mod manual_completion_anchor;
mod manual_completion_lifecycle;
mod markdown_alerts;
mod markdown_authoring;
mod markdown_autolink_input;
mod markdown_blank_line_runs;
mod markdown_block_quotes;
mod markdown_code_languages;
mod markdown_continuation_batch_deletion;
mod markdown_cross_style_edits;
mod markdown_deletion_audit;
mod markdown_edit_audit;
mod markdown_edit_spelling;
mod markdown_empty_continuations;
mod markdown_fence_ownership;
mod markdown_front_matter;
mod markdown_front_matter_boundaries;
mod markdown_front_matter_clipboard;
mod markdown_gfm;
mod markdown_indented_code;
mod markdown_inline_audit;
mod markdown_inline_breaks;
mod markdown_inline_typing_regressions;
mod markdown_insertion;
mod markdown_key_reprojections;
mod markdown_list_document_end;
mod markdown_literal_insertions;
mod markdown_local_paragraph_edits;
mod markdown_model_code_tables;
mod markdown_model_html_regressions;
mod markdown_model_references;
mod markdown_model_structure;
mod markdown_numbering;
mod markdown_paste_structure;
mod markdown_references;
mod markdown_reflow;
mod markdown_structure;
mod markdown_style_roundtrip;
mod markdown_table_boxes;
mod markdown_table_coordinator;
mod markdown_table_exit;
mod markdown_table_flow;
mod markdown_table_html_commands;
mod markdown_table_html_edit;
mod markdown_table_html_input;
mod markdown_table_layout;
mod markdown_table_typography;
mod markdown_tables;
mod markdown_test_support;
mod markdown_typing_boundaries;
mod model_transactions;
mod named_character_application;
mod named_character_code_adjacency;
mod native_document_options;
mod native_line_navigation;
mod native_navigation;
mod native_paste;
mod open_paragraph_styles;
mod page_down_navigation;
mod paragraph_editing_keys;
mod paragraph_menu_insertion;
mod paragraph_merge_adapters;
mod paragraph_replacement_policy;
mod paste_input_policy;
mod pending_named_character_style;
mod pending_typing_style;
mod persistence;
mod preview_code_indentation;
mod preview_shifts;
mod projection_fuzz_regressions;
mod projection_open_work;
mod prose_block_layout;
mod recovery_policy;
mod regex_commands;
mod replace_typing_style;
mod replacement_style_inheritance;
mod rich_caret_boundaries;
mod rich_edit_boundaries;
mod rich_lists;
mod search_regex;
mod select_all;
mod select_mode;
mod selection_delete_keys;
mod special_registers;
mod structural_caret_deletion_audit;
mod structural_selection_deletion_audit;
mod structural_style_transitions;
mod style_defaults;
mod style_model_transactions;
mod substitute_confirmation;
mod support;
mod text_width_ffi;
mod transaction_atomicity;
mod transformation_coverage;
mod typography;
mod undo_restoration;
mod untrusted_input_regressions;
mod user_style_defaults;
mod utf16_input_repair;
mod view_line_modes;
mod viewport_end;
mod viewport_horizontal_range;
mod vim_command_matrix;
mod vim_deep_semantics;
mod vim_exact_conformance;
mod vim_normal_additions;
mod vim_visual_additions;
mod vimscript_register_compatibility;
mod whitespace_settings_ffi;
mod window_commands;
mod wysiwyg_edit_error_audit;
mod wysiwyg_list_editing;
mod zoom_policy;

mod block_boxes;
mod containers;

mod diff_mode;
mod document_mode;
mod markdown_autodetect;

mod markdown_table_cell_selection;
mod markdown_table_commands;
mod markdown_table_cross_sweep;
mod markdown_table_motion_sweep;
mod markdown_table_selection_sweep;

mod markdown_table_ffi;

mod markdown_list_interruption;

mod html_images;
mod image_authoring;
mod image_styles;
mod link_authoring;

mod native_arrows;

mod ex_address_substitute;

mod command_audit;
mod ex_address_files;

mod audit_replay_regressions;

mod audit_format_regressions;
mod markdown_hard_break_action_audit;
mod markdown_inline_action_audit;
mod markdown_nested_owner_edits;
mod markdown_table_audit_fixes;
mod markdown_table_boundary_keys;

mod local_word_motion;

mod markdown_boundary_edits;
mod markdown_table_suffix_locality;

mod list_item_paragraph;
mod list_item_paragraph_input;
mod list_item_paragraph_integration;
mod list_paragraph_indent;
mod vimscript_core;
mod vimscript_positions;
mod vimscript_strings_files;

mod vimscript_abbreviations;
mod vimscript_event_compat;
mod vimscript_events;

mod vimscript_options;

mod vimscript_continuation;

mod modifiable;

mod registers_marks;

mod frontend_contracts;
mod indent_alignment;
mod markdown_block_edges;
mod markdown_code_exit;
mod open_line_contexts;

mod empty_paragraph_ownership;
mod markdown_code_row_deletion;
mod markdown_deletion_caret;

mod comment_style;

mod markdown_task_structure;
mod markdown_tasks;

mod splice_decline_fallback;
