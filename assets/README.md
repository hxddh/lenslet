# Bundled assets

## The app icon

Two circles, your code and AWS. What they share has the shape of a lens: that
is where Lenslet is, and what it shows.

- `app-icon.svg`: the source, on its tile (1024 × 1024, the tile 824 × 824
  with the margin macOS icons keep).
- `app-icon.png`: the same at 1024 × 1024; `scripts/package-macos.sh`
  makes `AppIcon.icns` from it.
- `app-icon-512.png`: 512 × 512, and `app-icon.svg` as the scalable icon,
  which `scripts/package-linux.sh` installs.

In the window (`crates/app/src/ui/style.rs`, `mark`) it is drawn without its
tile, in the app's own indigo.
