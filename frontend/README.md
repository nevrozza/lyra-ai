# Lyra frontend

React + TypeScript + Vite, Zustand for ephemeral UI state, TanStack Query for
server state. The dashboard and standalone client have separate entry points,
authorization domains and query clients. Rust embeds the production assets.
There is no legacy dashboard or runtime Node server.

## Build and run

Install Node.js LTS (20.19+ or 22.12+), npm and Rust/Cargo. From the repository root:

```sh
npm --prefix frontend run prepare:ui
cargo run --locked -p lyra-agent
# In another terminal (both can run together):
cargo run --locked -p lyra-client -- serve
```

The Windows launcher, macOS app/DMG build and standalone client launchers
automatically prepare assets. The locked build installs dependencies using
npm ci, typechecks/builds only when inputs or outputs change and rejects
failed builds. The installed binaries embed the assets.

For development, start Lyra Compute on loopback port 8786, then run
`npm --prefix frontend run dev`. This Vite preview is read-only.
`npm --prefix frontend test` runs the regression suite.

## Architecture

- A single shell owns navigation and connection lifecycles; changing tabs
  does not reload the document, recreate SSE or reset chat selection.
- Scoped keys isolate local projects from each remote enrollment and epoch.
  Offline history is a separate read domain, never a mutation target.
- Drafts and request receipts are in memory. Inactive histories and model
  evidence have bounded caches; obsolete online epochs are discarded.
- Server authorization, command approval and guarded filesystem boundaries
  remain in Rust. Client owner tokens never go to Compute.
- Shared styles, startup log and notification service worker remain in web/.
- Temporary GitHub Actions verification is isolated on a separate branch.
  Manual browser and real engine/paired-device smoke tests remain important.
