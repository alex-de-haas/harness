# Codex Provider

This native Rust app uses the ID `haas.codex-provider`. It can run alongside `hosty.codex-provider`. Both appear as **Codex Provider**. Check the ID in Core and give the new connection a distinct name in Harness. Existing chats, credentials and accounts remain with their original provider.

## Install a native preview

1. Make Git, Node.js 22 or later and the native Codex CLI available to the OS account running Core. The first setup needs access to GitHub and its release asset hosts.
2. Open Core's app installer and enter the [Codex Provider preview manifest](https://raw.githubusercontent.com/alex-de-haas/harness/codex-provider-preview/apps/codex-provider/manifest.json). On Windows x64 choose **release**. On Linux x64, Linux arm64 and macOS arm64 choose **release-unix**.
3. Review the provider roles. If the CLI is outside the service's PATH, set `HAAS_CODEX_BIN` to the absolute path of the native executable. On Windows choose `codex.exe`. Keep the CLI's bundled `codex-code-mode-host` helper available. Models with `tool_mode: code_mode_only` use it to call even a single MCP tool. Restart after changing this setting.
4. Open **Codex Provider → Настройки** as a host administrator. Choose **Добавить** and give the connection a name. For ChatGPT, enable device-code authorization on the account and follow the sign-in link. For OpenAI API, enter a key. Enable the required roles and leave unused roles unchecked.
5. In a new Harness chat, select the named connection and model. Verify an ordinary reply and resume the same chat. For voice, select the appropriate implementation in **Настройки → Голос**. Voice calls require API billing.

The preview pins the source commit and SHA-256 of each native executable. Setup uses Node.js to download the matching binary into the checkout's ignored `apps/codex-provider/dist` directory and verify it before every start. A valid cached copy works offline. Core runs the Rust executable directly and assigns a host port to the single loopback HTTP endpoint via `PORT`. `GET /health` checks the app process. A successful response does not test a login or make a paid API call.

## Data and access

Core revalidates the signed-in administrator on each connection request. API keys and renewable ChatGPT credentials live in Core's app-private secret store. The native CLI uses an isolated `CODEX_HOME` per connection under `HOSTY_APP_DATA_DIR/accounts`. Protect that directory like a credential store. The provider does not import the desktop CLI's login.

Core's settings backup includes only `connections.json` with the names, identifiers, revisions, authentication types and roles. It excludes credentials, native session files, and the execution journal. Restored connections require the matching Core secrets. Use a new connection to change the billing identity. Removing a connection deletes its credentials and local Codex home. Harness retains its own chat transcript.

## Agent v2 behavior

Harness 0.11 reads the `liveInput` flag from each active run. Plain text for the same executor can enter an executing turn through `turn/steer`. Attachments, a change of executor and an existing queue preserve the normal turn order. A lost acknowledgement leaves a durable receipt. Harness can look it up with the original request ID. Asynchronous questions use the same live turn while it is active and a reserved continuation once it finishes.

The preview accepts selected skills, attached images and UTF-8 files, and tools authorized through Core. The Codex app-server registers dynamic tools at thread creation. Start a new chat to pick up newly added dynamic tools. The provider checks the current authorization again on subsequent runs. Windows image delivery requires an inline result.

After an unexpected provider restart an interrupted run is marked unknown. Check the original operation before retrying. This preview does not guarantee removal of the native thread on chat deletion.

## Commands in a worktree

The provider needs the local Docker CLI and a Linux container engine on its default context for worktree commands. As the account running the provider, preload the pinned Node 24 Bookworm image once.

```sh
docker --context default pull node@sha256:2eff7bfe375e165896a9398f15ec98647a1882909c9fb31fca16dd3e1dfe3624
```

Attach a repository to the Harness workspace and start or resume a chat in it. Each turn with Core-issued worktree leases gets a private loopback MCP tool, `harness_worktree.exec`. A script can read and modify the selected tree immediately. The optional `worktree` number starts at 1. The provider verifies the current lease before each command. A chat without worktrees gets no command endpoint. The native host shell remains disabled.

Each call runs a Bash script from standard input in a fresh container with the selected tree mounted at `/workspace`. Python 3, patch, Node and npm are available. Commands have no network access, host credentials or host Git metadata. Use Core tools for Git operations. Commands run sequentially with a 100-second timeout, 2 CPUs and 2 GiB of memory. Each script can contain up to 64 KiB. Output is capped at 64 KiB per stream. Use smaller commands or narrow the output for large projects. If execution is interrupted, inspect the working copy before repeating a potentially destructive command.

## Build

The [source manifest](https://raw.githubusercontent.com/alex-de-haas/harness/main/apps/codex-provider/manifest.json) on `main` builds locally with stable Rust, Cargo and a C compiler. Its **dev** runtime supports an editable checkout. Run `cargo test --locked -p haas-codex-provider`, `cargo build --release --locked -p haas-codex-provider` and `node --test apps/codex-provider/scripts/install.test.mjs` from the repository root. Settings HTML, CSS and JavaScript are embedded in the binary.

The Codex Provider CI workflow tests and builds each native target, publishes a commit-specific GitHub prerelease and checks anonymous download integrity before updating the separate `codex-provider-preview` channel. The native binaries still require a separate Codex CLI and Core's runtime environment. See [the icon notice](assets/NOTICE.txt) for trademark information.
