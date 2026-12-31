# Code signing policy

**Today `liquify.exe` isn't signed.** Windows may say *"Windows protected your PC"* the first time
you open it; *More info → Run anyway* starts it. The plan is to have it signed by the SignPath
Foundation, which signs open source programs for free. This page is the policy that will apply from
then on.

## What is signed

Only `liquify.exe`, built from this repository's public sources by
[GitHub's own machines](../.github/workflows/windows.yml), from a release's tag. Nothing built on
somebody's computer, and no one else's program.

## Who

- Author and reviewer: [Abbas-AG](https://github.com/Abbas-AG). Changes proposed by others are reviewed before they are merged.
- Approver of each signature: [Abbas-AG](https://github.com/Abbas-AG)

Everyone with a role here signs in to GitHub and SignPath with a second factor.

## What it does on your PC

The first start sets Liquify up for your user only, without administrator rights: a copy in
`%LOCALAPPDATA%\Programs\Liquify`, a Start menu entry, a desktop shortcut, *Play with Liquify* for
music files, and an entry in *Settings → Apps*, whose *Uninstall* removes all of that. The portable
zip does none of it. Details: [WINDOWS.md](WINDOWS.md).

What it sends, and to whom: [PRIVACY.md](PRIVACY.md).

## Check a download yourself

Each release lists the SHA-256 sums of its files in `SHA256SUMS`. In PowerShell:

```powershell
Get-FileHash liquify.exe
```
