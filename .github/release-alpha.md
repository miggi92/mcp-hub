> [!WARNING]
> **This is an alpha.** It is unsigned and cannot update itself. Install the next version by hand over this one; your servers, settings and secrets stay.

**Installing**

- **Windows:** `mcp-hub_*_x64-setup.exe`. SmartScreen warns about an unknown publisher: *More info*, then *Run anyway*.
- **macOS:** `mcp-hub_*_universal.dmg`, for Apple silicon and Intel. Gatekeeper refuses an app from an unidentified developer. Right-click mcp-hub in Applications, choose *Open*, then *Open* again. If macOS says the app is damaged, run `xattr -dr com.apple.quarantine /Applications/mcp-hub.app` once.
- **Linux:** `.deb` for Debian and Ubuntu, `.AppImage` for others. The AppImage cannot install the hub into Claude yet, because its path changes on every start. Use the `.deb` for that.

`SHA256SUMS.txt` holds the checksum of every file.

