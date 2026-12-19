# Always Deploy Bitmunk Services with `bmdock`

Every Bitmunk service or binary container build and deployment (Cloud Run `BYOP`, Docker, OCI registries) MUST use **`bmdock`** to build a minimal, daemonless **`FROM scratch`** static musl OCI container image instead of `--no-build --base-image=osonly24` or hand-written Dockerfiles.

## Required Workflow

1. **Build & package with `bmdock`** (static musl ELF, zero OS base layer):
   ```bash
   bitmunk build <path> --release --static --docker -t <registry>/<repo>/<image>:<tag>
   # Or directly via bmdock:
   bin/bmdock build <path> --tag <image:tag> [--push] [--load] [--port 8080/tcp]
   ```
2. **Push & deploy the OCI image:**
   - Push directly to Artifact Registry / your OCI registry via `bmdock` (`--push`).
   - Deploy to Cloud Run using the pushed image:
     ```bash
     gcloud run deploy <service> --image=<registry>/<repo>/<image>:<tag> ...
     ```
3. **Why no base image is needed:**
   - Bitmunk's musl runtime embeds `rustls` and `webpki-roots` directly into the static ELF binary, so `FROM scratch` images require zero OS base layer and no `/etc/ssl/certs`.
4. **Only allowed fallback:**
   - Use `--no-build --base-image=osonly24 --run-upload` **only** when deploying to a **Starter Tier** GCP project that blocks custom images / Artifact Registry.
