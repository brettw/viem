# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Native verification

- **Verify save checks on Windows.** Run the [native tests](src/win/README.md)
  with `python scripts/validate.py native --native-filter ExternalFileChange,SaveLifecycle,HomePath,RenameAndLaunch`.
  Check Save As through symlinks and hard links, forced and ranged writes,
  a second disk change during confirmation, and `:wall` across windows.
  Retarget a real symlink during the temporary write and close the initiating
  split during Save As. Verify recovery follows the surviving buffer,
  `BufWritePre` edits reach disk and later edits stay dirty. Test shared and
  exclusive writers. Benchmark large alternate destinations with many open
  documents and check that the UI stays responsive.

- **Verify clipboard payload reuse on Windows.** Rebuild and run
  [the Windows native tests](src/win/README.md) against the new clipboard ABI.
