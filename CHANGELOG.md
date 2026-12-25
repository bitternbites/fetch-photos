# Changelog

All notable changes to this project are recorded here. Versions follow
[Semantic Versioning](https://semver.org/).

## 0.1.0

First minimum viable version.

- Connects to a Sony ZV-E10 (first generation) over Wi-Fi Direct, by scanning the camera's QR code.
- Browses the camera's photos page by page and downloads them to the gallery, with resume and retry. A file the camera refuses is reported instead of dropping the link.
- Groups bursts and similar shots into one cell with a +N badge.
- Marks photos that already have a Lightcraft export.
- Long-press and drag to select many photos or groups.
- Deletes from the camera when the camera allows it. Tested: the ZV-E10 in smartphone mode does not, so the button stays off.
- Prints on a Canon SELPHY QX20 over its own Wi-Fi, with a preview at the paper's real proportions: the whole 3:2 photo on white by default, or fill and crop with a draggable crop. Square paper tested on a real QX20.
- Every build is signed with the same key, so updates install over each other.
