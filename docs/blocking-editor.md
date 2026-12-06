# Command-line launchers and Git

`viem-cli` starts Viem, or hands its arguments (filenames, `+line`, `-o`, `-O`,
`--diff`) and working directory to the running process, and returns once the
request is accepted. `blocking-viem <file>` does the same but waits until every
view of that document has closed, which is what Git's editor needs.

On macOS both helpers live in `Viem.app/Contents/MacOS`. Leave them in the
bundle and symlink them onto your `PATH` if you like:

```sh
ln -s /Applications/Viem.app/Contents/MacOS/viem-cli "$HOME/.local/bin/viem"
git config --global core.editor '"/Applications/Viem.app/Contents/MacOS/blocking-viem"'
```

For a development build, use `.build/release-app/Viem.app` instead; it survives
later debug builds.

On Windows, keep `blocking-viem.exe` beside `Viem.exe`, put that directory on
`PATH`, and run:

```powershell
git config --global core.editor 'blocking-viem'
```

Use `:wq` to save and finish. `:cq` (or `:cq N`) cancels a commit: it abandons
**all open documents** without saving and exits Viem with status 1 (or N),
which every waiting caller receives. `:q!` reports success with the file's
existing contents.
