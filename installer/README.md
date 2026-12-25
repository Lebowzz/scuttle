# Looking to install Scuttle?

This folder is only the installer's **source code**; there is nothing to click here. Get the ready-made installer instead:

<a href="https://github.com/Lebowzz/scuttle/releases/latest/download/Scuttle-Setup.exe"><img src="../docs/download.svg" width="340" alt="Download Scuttle-Setup.exe for Windows"></a>

Double-click the downloaded file, then open **Scuttle** from the Start Menu.
If Windows says "Windows protected your PC", see [the install steps](../README.md#install).

---

**For developers:** this is a standalone crate that embeds the two release exes. Don't build it on its own; run
`tools\release.ps1` from the repo root, which builds the app first and writes `dist\Scuttle-Setup.exe`.
