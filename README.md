# Harness

A self-hosted chat client for agents installed through Hosty. The app ID is `haas.harness`. It can run alongside the original Harness with an independent database. It does not import data, account secrets, or native sessions from other installations.

This repository contains the new application. The Rust client for the platform interfaces lives [beside the other Core SDKs](https://github.com/alex-de-haas/docker-host/tree/bb0dad0ff7277ced48ca58c6cf6f9d41bcb93c83/packages/app-sdk-rust). Agent providers run independently and own their connections.

## First integration

- Sign in with an assigned host administrator account. The backend exchanges the one-time authorization code, validates the user with Core and discovers Agent v2 implementations.
- Choose a connection, model and reasoning effort directly or create a profile. New chats start without a profile.
- Resume a native session for the same selection. Changing the selection schedules a new native session in the same chat with an explicit choice of how much prior text to carry over.
- Keep a durable queue, cancel a waiting message, request a stop and wait for confirmation. A per-user limit and a separate provider capacity check govern admission.
- Review chat history, tool summaries and in-run approval or question requests. The compact panel at `/assistant#draft=...` opens a draft for manual submission.

This first integration observes run snapshots. Agent v2 currently lacks a general live text input operation. Additional prompts wait their turn. Questions that require a separate native continuation, native context cleanup, file uploads, workspace management, MCP delegation, speech and advanced diagnostics are outside this first integration. The profile launch flag is reserved for the delegation policy. A deleted chat removes its local history. Provider-owned history follows the provider's retention policy.

## Open a draft from Shell

Review the Assistant role and select this installation in Shell. The Assistant v1 interface accepts text and installed app IDs. Harness validates every request with Core and keeps each handoff private to the user and calling installation. Only finalization creates a visible chat. Replaying a request returns the same chat. Deleting it prevents a replay from recreating it.

The panel opens an editable draft with the app IDs shown as plain `@app.id` references. References grant no access to the applications. Choose a connection and press Enter to send. Edits stay in the current browser tab. The saved incoming draft is consumed when a message is successfully queued. Attachments are not advertised.

After sign-in, the embedded panel verifies the parent installation and the current user through Core. It reports readiness directly to that window. The readiness message includes the current chat route and excludes draft text, chat titles and credentials.

## Runtime

Build from the repository root with Docker BuildKit.

```sh
docker build -t ghcr.io/alex-de-haas/harness:0.2.1 .
```

Install [the manifest](apps/harness/manifest.json) in a test Core with the local image available. Review `providers.agent` for model access and `apps.read` for validating incoming app references. Select the Docker runtime for normal operation. Grant an administrator access and configure a provider in its own application. This early build expects the image to be built locally. Preserve installed image digests across restarts. Build revisions under distinct version tags and update through the normal installation workflow.

One Rust process serves the built React app, the HTTP API and the queue. Port 8080 is internal. Mount persistent writable storage at `/data`, including the SQLite WAL. The startup script drops privileges to the volume owner, using UID 10001 for a private subdirectory on root-owned mounts. Use a single instance per database. Back up the data as private conversation content. Core injects the app identity and service credentials. The process refuses to run as a different app. A restart needs a fresh authenticated visit to resume observation and queue dispatch. Grants stay out of SQLite.

The optional local development runtime needs Node 24, npm, stable Rust and the native build toolchain. Core assigns the port and data directory. No separate Node service is required at runtime.

## Checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --workspace
cd apps/harness/web
npm ci
npm test
npm run build
npx playwright install chromium
npm run test:browser
```

The HTTP tests use real SQLite databases and loopback fixtures for Core and Agent v2. The browser suite uses synthetic accounts and messages. No live model or production installation is required for these checks.

## License

New application code is [MIT](LICENSE). See [component notices](apps/harness/web/public/NOTICES.txt) and [font license](apps/harness/web/public/OFL.txt). Vite emits a dependency license report in the built web assets.
