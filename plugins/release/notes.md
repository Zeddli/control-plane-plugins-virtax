virtax @OFFICIAL@ with control-plane plugins: one small WebAssembly file, installed once, decides for the whole cluster who may make a machine, where it goes and what is counted, and every node comes to the same answer.

**This is a changed copy of virtax @OFFICIAL@. It is not made, checked or supported by virtax's authors.** `virtax-control`, `virtax-worker`, `virtax-ingress`, `vx` and `virtax-install` are built from this repository at this tag. The guest, the host's kernel module and all the rest are the files of virtax's own release, byte for byte.

### Install

On your own computer, which reaches the servers over SSH:

```bash
curl -fsSL https://github.com/@REPOSITORY@/releases/download/releases/@VERSION@/install.sh | sh
```

It puts `vx` and `virtax-install` into `~/.local/bin`, and the five plugins into `./virtax-plugins`.

**A new cluster:** `virtax-install init` writes `cluster.toml`. Put your servers in it, then run `virtax-install up cluster.toml`.

**A cluster that runs virtax's own @OFFICIAL@ or older:** put this into its `cluster.toml` and run `virtax-install up cluster.toml`. Its machines move to other workers while each worker is changed.

```toml
[release]
url = "https://github.com/@REPOSITORY@/releases/download"
version = "@VERSION@"
```

For an hour from then on (`raise_after`) virtax's own release can be put back the same way. After that the cluster has taken up the rules that plugins need, and it cannot go back.

[OPERATING.md](https://github.com/@REPOSITORY@/blob/releases/@VERSION@/plugins/OPERATING.md) says how to run it: going over and back, who may change plugins, what to watch, and what to do when something is wrong. [The page about plugins](https://github.com/@REPOSITORY@/blob/releases/@VERSION@/plugins/README.md) says what the five do and how to write your own.

### Terms

virtax's core is under the PolyForm Noncommercial License 1.0.0 with virtax's exception for small companies: what [LICENSE](https://github.com/@REPOSITORY@/blob/releases/@VERSION@/LICENSE) asks for a use of virtax holds for this copy, too. The plugins, what runs them and what they are written with are under the Apache License 2.0.

### Check what you got

`SHA256SUMS` lists every file, and `virtax-install` and `install.sh` hold what they fetch against it. GitHub attests where each was built:

```bash
gh attestation verify FILE --repo @REPOSITORY@
```

Seven of the files are virtax's own, and attested there: the two of the guest and the two of its sources (`virtax-guest-*`), the two of the host's kernel module (`virtax-host-dkms*`) and `LICENSES.tar.gz`. For these, put `--repo boxd-sh/virtax`.
