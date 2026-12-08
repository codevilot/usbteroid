# Packaging

Tag workflow builds glibc Linux x86_64 and ARM64 archives and Debian packages. It creates a draft release with SHA-256 sums. npm stages Linux platform packages from a published release and checks the artifact sums before packaging. Its wrapper verifies the installed binary before launching it. Cargo and npm publishing workflows require manual dispatch after registry credentials or trusted publisher relationships are configured.

For a first crates.io publication, establish crate ownership and the trusted publisher relationship according to the [crates.io guide](https://crates.io/docs/trusted-publishing). Configure all three npm packages separately according to [npm trusted publishing](https://docs.npmjs.com/trusted-publishers/). The registry may require an initial authenticated or staged publication to create the package before configuring OIDC.

Debian installation places the binary at `/usr/bin/usbteroid`. Explicit registration uses `sudo usbteroid service install`. Enable it separately with `sudo systemctl enable --now usbteroid.service`. The service runs a read-only monitor using a dynamic user. Retrieve service events through `journalctl -u usbteroid.service`.
