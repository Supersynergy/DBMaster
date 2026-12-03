# DBMaster for macOS

A multi-format data viewer and editor for Parquet, CSV, JSON, XLSX, and more.

This build is for Apple Silicon (arm64) Macs.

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

### Command-line installer

The [installer for this fork](https://github.com/Supersynergy/DBviewy/blob/master/get-octa.sh)
checks the release archive's checksum and the staged app's signature. It
installs to `~/Applications` unless you specify a different folder. An
upgrade keeps the previous copy and prints its backup path. If
`DBviewy.app` is still present, the installer leaves it alone.

The command remains `octa`. The installer updates a link to a previous
copy in the same folder, but keeps an unrelated command or link.

## Run from the command line

```bash
/Applications/DBMaster.app/Contents/MacOS/octa [file]
```

Optionally link it onto your `PATH` (`/usr/local/bin` does not exist on a
fresh Apple Silicon Mac):

```bash
mkdir -p ~/.local/bin
ln -s /Applications/DBMaster.app/Contents/MacOS/octa ~/.local/bin/octa
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
```

## Uninstall

Quit DBMaster and move its app bundle to the Trash. Remove `~/.local/bin/octa`
only if it is a link you made for this copy. Keep older apps or rollback
copies until you no longer need them.

In Finder, choose **Open With > DBMaster** for a workbook or data file.
Select several files to open them as tabs. DBMaster registers as an
alternate editor, so installing it leaves your default apps in place.
