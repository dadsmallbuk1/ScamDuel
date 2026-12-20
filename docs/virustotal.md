# VirusTotal results (v1.0.0)

Scanned on 2026-12-19. The SHA-256 of each file is in the link, so you can check that the file you downloaded is the
one that was scanned (in PowerShell: `Get-FileHash <file>`).

| File | Result | SHA-256 |
|---|---|---|
| `ScamDuel-Setup.exe` (the installer) | [1 / 69](https://www.virustotal.com/gui/file/eaf93e691f0ea399c1ef5b03586705fe0bb82c85cc0c79f3d05444774eaae13b) | `eaf93e691f0ea399c1ef5b03586705fe0bb82c85cc0c79f3d05444774eaae13b` |
| `files\ScamDuel.dll` (the mod) | [0 / 69](https://www.virustotal.com/gui/file/cd7b197ab74e13f0814f80a1cb250266c14385765a33d0b53455cc48bf6ba57d) | `cd7b197ab74e13f0814f80a1cb250266c14385765a33d0b53455cc48bf6ba57d` |

The one detection on the installer is SecureAge. It's a false positive: the installer is a small, unsigned program
that copies files and renames an exe, which some heuristic scanners treat as suspicious. Its whole source is in
[`installer/src/main.rs`](../installer/src/main.rs), with no dependencies, so you can read it or build it yourself.

The other files in the zip are the three runtimes, built unchanged from their release tags plus the phone-hook patch
in this repository. They are the LarpCity, VIctory Bogdy and VODKA projects' own code, so they weren't scanned here.
Their SHA-256 values are in the zip's `files\SHA256SUMS.txt`, and the installer checks every file against them:

| File | SHA-256 |
|---|---|
| `files\larpcity-1.3.1\larp.exe` | `8220c94878e6a3b43dfc9a0f243af404e33309b5be93dd2dd1b80e0630e6cd7c` |
| `files\victory-bogdy-2.5.0\victory-amd.exe` | `f6c6a1372f8beb4b4a7f5434801a18905e07f9f87df79e4892b8436b847485b8` |
| `files\vodka-0.7.6\vodka.exe` | `fec64f7f5255ca5d690c8807cf4e340f1c5ac7fa67dea4b1a83ff699c0117440` |
| `ScamDuel-v1.0.0-win64.zip` (the download) | `7ea210b9a62ddbdd4b0b673f2cecb6d929df823edb66ef8cb111e6e1c5904aae` |
