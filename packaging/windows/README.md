# Windows x64 packages

The MSI installs `flint.exe` for the current user and adds its folder to the user
PATH. Open a new terminal after installation and run `flint version`. Uninstall
through Installed Apps. For portable use, extract the ZIP and run
`.\flint.exe version`. Pass `--state-dir` to `flint run` to choose where it stores
runtime state.
Both the MSI and portable ZIP include Flint's `LICENSE` and `NOTICE` files.

## Build

On Windows x64, use Rust with the `x86_64-pc-windows-msvc` target and MSVC build
tools, PowerShell, and WiX 5. Run from the repository root:

```powershell
dotnet tool install wix --version 5.0.2 --tool-path target/flint-release-tools
$wix = './target/flint-release-tools/wix.exe'
./packaging/windows/build.ps1 -WixPath $wix -UnsignedPreview
```

For a signed build, supply the Windows SDK SignTool path, a code signing
certificate in the current user's Personal store, and its RFC 3161 timestamp URL:

```powershell
./packaging/windows/build.ps1 -WixPath $wix -SignToolPath $signTool -CertificateThumbprint $thumbprint -TimestampUrl $timestampUrl
```

The script signs and verifies the executable before packaging, then signs and
verifies the MSI. Both packages and their `SHA256SUMS.txt` are written to the
printed directory under `target/windows-release`. Confirm the downloaded
package's SHA-256 against the checksum published with the release before use.
