# Changelog

All notable changes to this project are recorded here. Versions follow
[Semantic Versioning](https://semver.org/).

## 0.1.0

First minimum viable version.

- Connects to a Sony ZV-E10 (first generation) over Wi-Fi Direct, by scanning the camera's QR code.
- Browses the camera's photos page by page and downloads them to the gallery, with resume and retry. A file the camera refuses is reported instead of dropping the link.
- Groups bursts and similar shots into one cell with a +N badge.
- Marks photos that already have a Lightcraft export.
- Prints on a Canon SELPHY QX20 over its own Wi-Fi, center-cropped to fill the paper. Square paper tested on a real QX20.
- Every build is signed with the same key, so updates install over each other.
