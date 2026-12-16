# AUR packaging for fcp

`PKGBUILD` builds `fcp-rs` from the `fcp-v$pkgver` git tag.

## Publishing a new version

1. Update `pkgver` in `PKGBUILD`.
2. Make sure the matching `fcp-v$pkgver` tag exists and the release workflow
   has attached the tarballs.
3. Regenerate `.SRCINFO`:

   ```bash
   cd packaging/aur-fcp
   makepkg --printsrcinfo > .SRCINFO
   ```

4. Push to the AUR:

   ```bash
   git clone ssh://aur@aur.archlinux.org/fcp-rs.git /tmp/fcp-rs-aur
   cp PKGBUILD .SRCINFO /tmp/fcp-rs-aur/
   cd /tmp/fcp-rs-aur
   git add PKGBUILD .SRCINFO
   git commit -m "upgpkg: fcp-rs $pkgver-1"
   git push
   ```
