# DBMaster for macOS

The packaged app runs on Apple Silicon (arm64).

## Install

Drag `DBMaster.app` into `/Applications` (or `~/Applications`).

The app is **ad-hoc signed but not notarised**, so macOS Gatekeeper refuses
the first launch of a copy downloaded with a browser. Use Open Anyway
only if you trust the source.

### Open Anyway

1. Double-click `DBMaster.app` and click **Done** (or **OK**) when macOS refuses.
2. Open **System Settings > Privacy & Security**, scroll down to
   *"DBMaster.app was blocked"* and click **Open Anyway**.
3. Confirm with your password and **Open Anyway** once more.

After that, double-clicking opens the app normally. (Control-click > Open did
this up to macOS 14; macOS 15 removed it.)

### Verify the download

Download `SHA256SUMS` into the same folder and run
`shasum -a 256 --check --ignore-missing SHA256SUMS` before you open the
archive. Stop if it fails.

**Check for Updates** opens the [DBMaster releases](https://github.com/Supersynergy/DBMaster/releases).
DBMaster does not replace a running app.

## Run from the command line

```bash
/Applications/DBMaster.app/Contents/MacOS/DBMaster [file]
```

Optionally link it onto your `PATH` (`/usr/local/bin` does not exist on a
fresh Apple Silicon Mac):

```bash
mkdir -p ~/.local/bin
ln -s /Applications/DBMaster.app/Contents/MacOS/DBMaster ~/.local/bin/dbmaster
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
```

## Remove or roll back

Quit DBMaster and move its app bundle to the Trash. Remove `~/.local/bin/dbmaster`
only if it is a link you made for this copy. Keep older apps or rollback
copies until you no longer need them.

In Finder, choose **Open With > DBMaster** for a workbook or data file.
Select several files to open them as tabs. DBMaster registers as an
alternate editor, so installing it leaves your default apps in place.
