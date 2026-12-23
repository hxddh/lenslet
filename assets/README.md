# Bundled assets

## The app icon

A lenslet is a small lens. The mark is one seen from its edge, where it is
also a lowercase l: the light of everything your code did goes in, and comes
out at one point, the call that explains the rest.

- `app-icon.svg`: the source, on its tile (1024 × 1024, the tile 824 × 824
  with the margin macOS icons keep).
- `app-icon.png`: the same at 1024 × 1024; `scripts/package-macos.sh`
  makes `AppIcon.icns` from it.
- `app-icon-512.png`: 512 × 512, and `app-icon.svg` as the scalable icon,
  which `scripts/package-linux.sh` installs.

In the window (`crates/app/src/ui/style.rs`, `mark`) it is drawn without its
tile, in the app's own indigo and teal.
