# Codex Provider

This native Rust app uses the ID `haas.codex-provider`. It can run alongside `hosty.codex-provider`. Both appear as **Codex Provider**. Check the ID in Core and give each connection a distinct name in the provider's settings. Existing chats, credentials and accounts remain with their original provider.

**Upgrading to 0.2.0** moves worktree commands from Docker to the local Codex CLI. The provider no longer needs Docker. Finish all runs on earlier releases before updating. The new provider cannot clean up unfinished Docker commands from the previous release. Install the build tools your projects use on the provider host. Review [command approvals](#command-approvals) before running code. Existing connections start in **Спрашивать меня** mode.

## Live

Core 0.208.0 adds the reviewed `live` role. In **Настройки**, enable **Live** on one
OpenAI API connection. Existing connections start with Live off. A ChatGPT sign-in
cannot supply Live. Grant `providers.live` separately to each trusted app, such as
Game Guide and Media Server. These apps expect one compatible named connection.

The provider publishes each enabled connection under its stable ID. A caller presents
a short-lived Core credential for that connection. The provider rechecks access after
receiving the request and resolves the API key locally. Disabling Live prevents new calls.
Clients must close established sessions when finished.

Live v1 exchanges WebRTC SDP at `/api/live/v1/sessions` using GPT-Live 1.2. When the
caller requests web search, the session can delegate to Responses. The separate
`/api/live/v1/answers` operation sends text and source labels to GPT-6 Luna through
Responses with storage disabled and no tools. All Live operations can incur API charges.

The `pcm-stream` capability at `/api/live/v1/stream` bridges a trusted backend's
authenticated WebSocket to GPT-Live 1.2. It accepts a bounded start message, PCM16
microphone audio if requested and plain-text follow-up questions. Dictation sessions
run on silence. Audio and captions return through the same socket. Each connection
is limited to three minutes, with a one-minute idle limit for dictation.

## Install a native preview

1. Make Git, Node.js 22 or later and the native Codex CLI available to the OS account running Core. The first setup needs access to GitHub and its release asset hosts.
2. Open Core's app installer and enter the [Codex Provider preview manifest](https://raw.githubusercontent.com/alex-de-haas/harness/codex-provider-preview/apps/codex-provider/manifest.json). On Windows x64 choose **release**. On Linux x64 and arm64 choose **release-unix**. Prebuilt macOS binaries are temporarily paused.
3. Review the provider roles. If the CLI is outside the service's PATH, set `HAAS_CODEX_BIN` to the absolute path of the native executable. On Windows choose `codex.exe`. Keep the CLI's bundled helpers alongside it, including `codex-code-mode-host` for models that call tools through Code Mode. Restart after changing this setting.
4. Open **Codex Provider → Настройки** as a host administrator. Choose **Добавить** and give the connection a name. For ChatGPT, enable device-code authorization on the account and follow the sign-in link. For OpenAI API, enter a key. Enable the required roles and leave unused roles unchecked.
5. In a new Harness chat, select the named connection and model. Verify an ordinary reply and resume the same chat. For voice, select the appropriate implementation in **Настройки → Голос**. Voice calls require API billing.

The preview pins the source commit and SHA-256 of each provider executable. Setup uses Node.js to download the matching binary into `apps/codex-provider/dist` and verify it before every start. A valid cached copy works offline. Core runs the Rust executable directly and assigns the loopback HTTP port via `PORT`.

Before opening its database or listening for requests, the provider runs `codex --version` in a temporary private profile. If startup fails, check `HAAS_CODEX_BIN`, the service account's PATH and its permission to execute the CLI. This check and `GET /health` require no model call. Verify account and model access separately in a chat.

## Command approvals

Open **Codex Provider → Настройки**, edit an agent connection and select **Подтверждения команд**. Finish active runs on that connection before changing the setting. The next run uses the saved mode, including when resuming an existing chat.

| Setting | How Codex handles commands |
|---|---|
| **Спрашивать меня** (`user`, default) | Codex runs permitted commands in its workspace sandbox. When it requests additional approval, Harness shows the request for your decision. |
| **Approve for me** (`auto_review`) | The same workspace sandbox applies. Codex routes approval requests to its automated reviewer. |
| **Полный доступ** (`full_access`) | Codex runs commands without a sandbox or approval prompts. Confirm the warning when enabling this mode in settings. |

The two sandboxed modes disable network access by default and allow writes to the working directory and the leased worktrees supplied at turn start. A write boundary does not guarantee that files outside it are unreadable. On Windows the provider selects the CLI's unelevated sandbox.

**Full access extends to the host.** Commands can use the service account's network access and read, change or remove any files accessible to that account, including files beyond the workspace. Use a dedicated account with limited OS permissions. Core continues to enforce MCP rules on tool calls. Those rules cannot restrict direct shell access.

## Working directories and resume

Attach repositories in Harness before starting a turn. Core resolves each worktree ID at the requested revision and issues a lease. The provider verifies the lease and local directory. Run it on a host where the same paths exist. On Windows use local drive paths. UNC paths, disk roots and directories overlapping provider data are rejected.

- The first leased worktree is the initial working directory (`cwd`). Other leased roots are available by absolute path. Commands and patches change real files immediately. Use Core tools for Git operations.
- Without an initial worktree, Codex starts in a temporary directory for that turn. Save durable changes in a worktree. On resume the provider sets the working directory again from the current run's resources. A previous shell's directory and temporary files are not persistent project state.
- If Core grants `prepare_workspace` or `acquire_workspace_lease` through MCP, the agent can acquire a worktree during a turn. The current directory stays unchanged. Use the returned absolute path for command working directories and patches. In a sandboxed mode Codex requests write access with `request_permissions`. The provider rechecks the lease with Core and grants access only to the exact leased directory for that turn.

Before sending the prompt, the provider can retry admission, skill snapshot lookup, worktree resolution, lease acquisition and MCP discovery. These steps share two retries per launch, with delays of 250 ms and 750 ms. Each worktree request has a 30-second timeout. Lease retries reuse both UUIDs. The provider never repeats the prompt during startup recovery. Look for `startup retry` and `startup failed` in the logs for the stage, attempt and elapsed time.

Every 25 seconds the provider checks execution authority and workspace activity with Core. Each run allows at most two retries per cycle across its admission check and all worktrees. Only temporary network errors and HTTP 408, 500, 502, 503 or 504 qualify. The provider waits 250 ms before the first retry and 750 ms before the second. Each retry has a five-second timeout. An explicit stop, a rejected grant or a changed lease interrupts execution immediately. Tool calls and permission decisions do not inherit this retry policy.

Look for `heartbeat retry` and `heartbeat cancel` in the provider log. Each entry identifies the run, the step that failed and the error category. The provider requests lease release at the end of the run. Stopping a run does not undo changes. Inspect the worktree before retrying an interrupted operation.

## Data and access

Core revalidates the signed-in administrator on each connection request. API keys and renewable ChatGPT credentials live in Core's app-private secret store. The native CLI uses an isolated `CODEX_HOME` per connection under `HOSTY_APP_DATA_DIR/accounts`. Protect that directory like a credential store. The provider does not import the desktop CLI's login.

Core's settings backup includes only `connections.json` with names, identifiers, revisions, authentication types, roles and command approval modes. It excludes credentials, native session files and the execution journal. Review restored modes before using a backup on a different host. Restored connections require the matching Core secrets. Use a new connection to change the billing identity. Removing a connection deletes its credentials and local Codex home. Harness retains its own chat transcript.

## Agent v2 behavior

Harness reads the `liveInput` flag from each active run. Plain text for the same executor can enter an executing turn through `turn/steer`. Attachments, a change of executor and an existing queue preserve the normal turn order. A lost acknowledgement leaves a durable receipt. Harness can look it up with the original request ID. Asynchronous questions use the same live turn while it is active and a reserved continuation once it finishes.

The provider accepts selected skills, attached images, UTF-8 files and tools authorized through Core. The Codex app-server registers dynamic tools at thread creation. Start a new chat to pick up newly added dynamic tools. Resuming a thread still requires current authorization. If Codex cannot resume the requested thread, the provider reports an error instead of silently starting another conversation. Windows image delivery requires an inline result.

After an unexpected provider restart an interrupted run is marked unknown. Check the original operation before retrying. This preview does not guarantee removal of the native thread on chat deletion.

## Build

The [source manifest](https://raw.githubusercontent.com/alex-de-haas/harness/main/apps/codex-provider/manifest.json) on `main` builds locally with stable Rust, Cargo and a C compiler. Its **dev** runtime supports an editable checkout. Run `cargo test --locked -p haas-codex-provider`, `cargo build --release --locked -p haas-codex-provider` and `node --test scripts/install.test.mjs` from the repository root. Settings HTML, CSS and JavaScript are embedded in the binary.

The Codex Provider CI workflow tests and builds each native target, publishes a commit-specific GitHub prerelease and checks anonymous download integrity before updating the separate `codex-provider-preview` channel. The native binaries still require a separate Codex CLI and Core's runtime environment. See [the icon notice](assets/NOTICE.txt) for trademark information.
