**Installing**

- **Windows:** `mcp-hub_*_x64-setup.exe`. SmartScreen warns about an unknown publisher: *More info*, then *Run anyway*. Stable versions also come as `mcp-hub_*_x64_en-US.msi`, for an installation for every user of the computer, with administrator rights.
- **macOS:** `mcp-hub_*_universal.dmg`, for Apple silicon and Intel. Gatekeeper refuses an app from an unidentified developer. Right-click mcp-hub in Applications, choose *Open*, then *Open* again. If macOS says the app is damaged, run `xattr -dr com.apple.quarantine /Applications/mcp-hub.app` once.
- **Linux:** `.deb` for Debian and Ubuntu, `.AppImage` for others. The AppImage cannot install the hub into a client yet, because its path changes on every start. Use the `.deb` for that. A `.deb` install is told about new versions but updated through this page; the AppImage updates itself.

`SHA256SUMS.txt` holds the checksum of every file.

Once installed, mcp-hub finds new versions by itself and installs them when you agree. Every update is signed by this project and checked before it is installed.
