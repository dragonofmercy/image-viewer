# Security policy

## Supported versions

Only the [latest release](https://github.com/dragonofmercy/image-viewer/releases/latest) gets security fixes. Please check that the problem still exists in that version before you report it.

## Reporting a vulnerability

Do not open a public issue. Use the [private report form](https://github.com/dragonofmercy/image-viewer/security/advisories/new) instead: only you and the maintainer can read the report. You need a GitHub account.

Please include:

- the version of Image Viewer and of Windows, and whether you use the setup or the portable zip
- what an attacker can do, and what the user has to do for it to work (open a file, click a link)
- the steps and the image file needed to reproduce it

Remove private pictures and personal data, including EXIF locations, from sample files first.

The fix and its publication are discussed in the private report. Please wait for the fixed version before you publish the details. You are credited in the advisory unless you prefer not to be.

## Scope

These are examples of problems to report privately:

- an image that runs code or corrupts memory when it is opened or saved
- an image that makes the app send data over the network
- a `dragon-imageviewer:` link that runs a program or changes files
- an update installed without a valid signature, or with the signature of another version
- a setup or an uninstall that deletes files or registry keys that do not belong to the app

An image that only fails to open, or closes the app without any other effect, can go in a normal [issue](https://github.com/dragonofmercy/image-viewer/issues).

A vulnerability in a bundled library (libheif, libde265, dav1d, aom, libjxl) should be reported to its own project. Report it here too if an image opened in Image Viewer can trigger it, so that the library gets updated.

The SmartScreen warning is expected, because the setup has no Authenticode signature. It is not a vulnerability.
