# Arch Linux packages

The [latest release](https://github.com/Exyons/Arke/releases/latest) includes a
native `arke` package for Arch Linux and CachyOS on x86-64. Download the package
and `SHA256SUMS` to the same directory.

```sh
sha256sum -c SHA256SUMS
sudo pacman -U ./arke-0.11.0-5-x86_64.pkg.tar.zst
```

Pacman installs the binary, application launcher, icons and license files.
Install `gvfs-smb` for SMB connections. Check that your system has a Vulkan
driver for your graphics hardware.

## Build from source

On Arch Linux, install `base-devel`, then run the following from this directory.
The recipe fetches the source at its Linux release tag and builds the package.

```sh
makepkg -s
sudo pacman -U ./arke-0.11.0-5-x86_64.pkg.tar.zst
```

The community port's `PKGBUILD.bin` recipe is here for users who want its
prebuilt tarball. The two recipes install to the same paths, so choose one.

## Prepare a release

Set `pkgver` and `pkgrel` in `PKGBUILD`. Tag the release commit with
`linux-<pkgver>-<pkgrel>`. Build the package with `makepkg` and upload it with a
`SHA256SUMS` file generated with `sha256sum`.
