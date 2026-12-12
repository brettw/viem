---
name: audit-themes
description: Compare Viem’s bundled Midnight themes after style edits and identify which changes need to be carried across variants.
---

# Audit Midnight Themes

Audit the working copies of `Midnight.json`, `Midnight Mono.json`, and
`Midnight Proportional.json` in `assets/themes/`. Include staged and unstaged
changes. Keep the audit read-only. Report any missing, unreadable, or invalid
preset.

## Find the intended change

Use the current presets as the source of styling decisions. If the user names
a source preset or describes an intentional difference, follow that direction.
When invoked by `$update-themes`, compare the captured pre-update files with
the new working copies to identify the edits from this update. For a
standalone audit, use each file's Git history. Check unstaged edits
against the index and staged edits against HEAD. A change in any one variant
can be the change that needs to propagate. If the direction is ambiguous,
report the competing values and the decision needed.

## Compare corresponding styles

- Compare the top-level appearance and the Markdown, Code, and Text sheets.
  Match block and character styles by ID within each sheet, ignoring JSON
  formatting and entry order. Include additions, removals and parent changes.
- Use Midnight as the reference for the family split. Its Markdown base
  family corresponds to Proportional and its Code base family to Mono.
  Each single-family variant uses its family across formats. Check that Text
  inherits its base font and size from Code in each preset.
- Compare shared properties across all three. Compare font-specific values
  such as size, weight, face and variation axes among peers using the same
  family. For explicit overrides, use the family at that style. A shared
  override may have peers in all three variants.
- Check whether a difference predates the edits or follows from an intentional
  variant override. Flag new drift within an override as well as drift in
  shared styles. Surface unexplained older differences separately.
- Resolve inheritance, including `based_on_variant`, before describing a
  visible difference. Keep explicit zero, false and empty values distinct
  from inheritance. Consult [core theme loading](../../../src/core/document/theme.rs)
  when you need to check a default or how a declaration resolves.

## Report

Lead with changes that need syncing. Give the affected format, style ID,
property, current values, and suggested source and destinations when clear.
Link to the relevant entries. Summarize the base-family relationships and
any intentional differences briefly. If the presets agree, say so.
