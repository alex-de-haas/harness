# Harness

A self-hosted chat client for agents installed through Hosty. The app ID is `haas.harness`. It can run alongside the original Harness with an independent database. It does not import data, account secrets, or native sessions from other installations.

This repository contains Harness and three independently installed Rust providers. [Codex](apps/codex-provider/README.md) and [Claude Code](apps/claude-code-provider/README.md) use the host CLIs. [Ollama](apps/ollama-provider/README.md) connects to a running Ollama server. The Rust client for the platform interfaces lives [beside the other Core SDKs](https://github.com/alex-de-haas/docker-host/tree/df1073bbb2e095b1ac87da3e57e6106f4cfd0330/packages/app-sdk-rust).

Marketplace discovers all four apps independently. The [Harness feed](https://raw.githubusercontent.com/alex-de-haas/harness/preview/apps/harness/feeds.json) follows the published container. The [Codex Provider feed](https://raw.githubusercontent.com/alex-de-haas/harness/main/feeds/codex-provider/feeds.json) follows the binary release manifest on `codex-provider-preview`. Keep the provider feed outside the binary build inputs so that changes to discovery metadata do not republish a release.

Provider feeds are under `feeds/<provider>/feeds.json`. Each provider publishes a pinned manifest on its own `<provider>-preview` branch. CI selects the affected applications on pull requests and main pushes. Changes in `providers/agent` affect all three adapters. Changes in `providers/runtime` affect Claude Code and Ollama. A lockfile change selects only applications whose dependency graph changed. Tests for selection run with `python3 -m unittest discover -s .github`.

## Chat and development

When embedded, Harness follows the Shell theme as it changes. In a separate window, choose system, light or dark in the sidebar.

- Sign in with an assigned host administrator account. The backend exchanges the one-time authorization code, validates the user with Core and discovers Agent v2 implementations.
- Choose a connection, model and reasoning effort directly or create a profile. New chats start without a profile.
- Resume a native session for the same selection. Changing the selection schedules a new native session in the same chat with an explicit choice of how much prior text to carry over.
- Use the pencil beside a waiting message to take it out of the queue and edit it. The composer must be empty. It restores the text, files, app references, agent selection and context settings. Send it again when ready. Cancelling with **×** discards the queued prompt. Structured answers, external launches, delegated assignments and fixed retries have separate delivery rules and cannot be edited this way.
- Request a stop and wait for confirmation. A per-user limit and a separate provider capacity check govern admission.
- Review chat history, tool summaries and in-run approval or question requests. The compact panel at `/assistant#draft=...` opens a draft for manual submission.
- Open the attention inbox to answer active requests across chats. Agent questions support Markdown in both the inbox and the chat. Links open in a new tab. Draft answers follow the exact request and revision between the inbox and the chat until you reload or sign out.
- Answer asynchronous questions in the chat or the attention inbox, including after the agent finishes. The reply waits in the chat queue until the agent stops. Cancelling a queued reply reopens the question. Harness resumes the original native session with the provider's reserved run and a reference to the structured answer. A change of agent or session invalidates that continuation.
- Use the close button on an asynchronous question to dismiss the whole card in Harness without sending a reply. This also clears its attention badge across tabs and restarts. A revised question can appear again. Approvals and questions awaiting a response in the current run stay visible.
- Use Ctrl+K or Cmd+K to search chat and workspace titles and visible prompts and replies. Message search returns one match per chat, up to 50 chats. Opening an older result or pin reveals the earlier turns.
- Drag either sidebar, use its keyboard arrows or double-click the divider to reset it. Workspace details and pinned messages share one inspector. Small windows use drawers.
- Choose **Анализ статистики** in chat or workspace diagnostics to open a separate draft in the same active workspace. Edit the short request and choose a profile in the composer. Only Send creates the chat and starts work.
- View native agent outputs in the chat. Both Codex providers can return generated images when supported by the connection and model. Image delivery requires Core 0.195.0 or later. For the original `hosty.codex-provider`, use version 0.16.0 or later.

- Use the plus menu to attach files, include installed app metadata (`@`) and insert saved prompts (`!`). Paste screenshots directly into the composer. The app keeps files in its own SQLite database. Each file can be up to 25 MiB. A message accepts up to 20 files, subject to provider limits. Unsent uploads expire after 24 hours and have a combined 128 MiB limit per user. Deleting the chat removes its local attachments. Provider-owned history follows the provider's retention policy.
- Long prompts show the first five lines that fit the chat width. Choose **Показать полностью** to read the full message and **Свернуть** to return to five lines. Attachments stay visible.
- Sent prompts support Markdown. A green badge with a check marks an app included in the message context. Typing a known app ID with or without `@` gives it a neutral badge without attaching metadata. Hover over a badge to see the ID. Code and links keep their original text. Search, quotes and the agent use the original prompt.
- Use a fenced `mermaid` block in a prompt or reply to show a diagram. Harness renders it locally as a static image in the current theme. Switch to the source with **Код**, zoom with **−** and **+**, or select the percentage to reset. If rendering fails, the source stays visible.
- In **Настройки → Голос**, select an installed speech provider. Dictation requires a secure browser context and microphone access. Stop recording to insert the transcript for editing. A recording can last up to ten minutes. Click the speaker in a reply header to read the reply aloud. Pause, resume or stop above the message field. Long replies use the selected provider’s limit of up to 4,000 UTF-16 units per request. Stopping cancels the remaining parts. A change of connection stops the next part from being sent.
- Configure **Инструменты MCP** for this Harness installation across all chats, profiles and agent providers. Core confirms and stores each tool's mode.
- General instructions ask agents to create or reuse the task’s leased Core workspace before editing code. Users can edit or clear this default in Settings. Upgrade seeds only previously empty instructions once. This guidance does not enforce filesystem isolation.
- Harness loads the built-in `hosty-platform` skill and its introduction from Core for every new native session, including chats without a profile. Existing sessions receive missing guidance in their turn context. If Core cannot supply the required skill, Harness does not send an ungrounded turn. Profiles select additional skills. Changing the selection starts a fresh native session on the next turn with the last exchange. A package update takes effect in a new native session.
- Group chats in a workspace, attach source repositories, review local changes and PRs, and manage test environments. The activation dialog lets you choose which components to switch and refreshes the plan before confirmation. Pinning and completion of local-only workspaces stay in Harness. For a linked workspace, Harness requests Complete or Resume from Core and updates the local state after confirmation. Cleanup requires separate confirmation. A failed cleanup keeps the workspace visible. Retry uses the same Core request. Harness waits for Core to confirm removal of workspace resources before deleting the chats. If another client already deleted the workspace, choose **Удалить** and confirm local cleanup. Harness checks again that the workspace is absent, then removes the workspace entry, chats and attachments from this installation only. Hosted pull requests and remote branches remain on GitHub.
- The pull request list reads current open PRs from Core in pages of 100. The history view adds PRs linked to retained workspaces. While visible, the page listens for Core changes and falls back to timed refreshes. The Core GitHub scheduler determines how fresh the observations are.

### Reading a turn

Open **Вызовы инструментов** to see commands, file edits and other calls in execution order.
The header adds up known durations and the lines changed by successful edits in this group.
Editing the same file twice counts both operations. Missing line counts appear as **Нет данных**,
and **частично** marks a subtotal. Open a row to inspect the retained details. Clearing diagnostic
texts removes those excerpts. The compact history keeps the file summaries for new edits.
The row shows recognized command names and common options. Open it for the original command
when available. Full arguments and output stay out of the chat feed and exported history.

Codex Provider 0.4.0 counts lines before shortening diagnostic text. A multi-file call shows up
to 24 paths and includes every known file in its total. Older conversations use complete,
retained diagnostic fragments when available. Clearing those fragments also removes any
counts derived solely from them.

Harness follows a running provider from its saved event cursor even when the chat is closed. Harness keeps a healthy stream open across snapshot checks while the grant, provider and run generation stay the same. Tabs with the same user grant and checkpoint share that stream. When the stream already covers the saved interval, Harness reuses its events to restore message and tool order. Text and tool events reach the open chat immediately. Harness checks the provider snapshot within 8 seconds of progress or after 30 seconds of silence. Decisions, run state changes, new outputs, stop and manual checks wake the worker early. Only a confirmed snapshot can release the execution slot.

After an unexpected disconnect or a gap Harness immediately checks the same run and uses 3-second snapshot checks for 30 seconds before trying the stream again. Startup, ambiguous admissions, interrupted runs and stops retain their existing recovery paths. The browser continues to reconcile saved history, with slower reads while a shared feed is connected.

The open chat listens for live updates to the current run. Short bursts of text are displayed together, with word-by-word updates disabled for reduced motion. Refreshes, reconnects and completed turns reconcile against the saved history. The live view never starts a run or writes to the conversation.

Harness orders replies, tool groups and generated files by their first provider event. An image appears where generation started and stays there when the file arrives, even if later images finish first. On opening a previously saved chat, Harness attempts to recover missing positions in the background using the original provider and the signed-in owner's access. If the journal has expired, the saved files and messages remain available, but their exact order may be unknown. A combined result from the provider does not add another copy of the displayed answers. A handoff of the last answer includes only the final reply.

If the provider confirms the prompt never reached the agent, Harness shows **Сообщение не отправлено** under the message and identifies the failed step. For a temporary failure on the latest interactive message, **Отправить повторно** submits the saved text, attachments and app mentions with a new run ID. Harness rechecks access and the worktree selection. The button requires a confirmed stop, a closed writer scope and an empty queue. **Продолжить** only resumes queued messages. Typing “повтори” sends a new prompt.

Older failures without delivery evidence and uncertain tool outcomes do not offer this retry. When a tool might have made changes, check its result before continuing.

After a confirmed automatic stop, Harness distinguishes a refused access check from an unavailable check and identifies whether it concerned the agent or the workspace. A pause icon marks interrupted work. When the run shows activity and the provider confirms that all writers stopped and tool outcomes are known, **Подготовить сообщение** fills an editable draft asking the agent to check prior changes before it continues. You decide whether to send it. If messages are already waiting, **Продолжить очередь** resumes that queue explicitly.

### Core source in a workspace

With Core 0.201.0 or later, grant Harness the optional `core.workspace.prepare` permission and configure the Core source repository. Select **Hosty Core** under **Компоненты** when creating a workspace or use **Репозитории и PR → Добавить репозиторий** in an existing one. You can select Core by itself or alongside apps. When the configured source is a tag, specify the development branch.

Core 0.206.0 and Harness 0.20.0 support independent GitHub repositories. Grant the optional `repositories.workspace.prepare` permission to Harness. Choose **GitHub** when creating a workspace or under **Репозитории и PR → Добавить репозиторий**. Select a connected account and enter `owner/name`. Grant `core.repositories.read` to browse the account's repositories, including private ones. Leave the branch blank for the repository default. Each repository needs an existing branch with a commit.

A repository can be the only component. The agent receives its working directory and branch alongside other components. Workspace source is visible to authorized workspace administrators. Git publication retains its own permissions. Only app and Core bindings participate in runtime selection and preview.

Adding Core retains the running versions. A test environment uses the selected checkout's Core project. Live activation is a separate decision. If an app shares the repository, the inspector distinguishes the explicit Core binding from a possible activation candidate.

After you confirm a switch, Harness keeps the preparation running if you close the panel or disconnect. Reopen the workspace to check progress. If Core released a failed preparation and has since restarted or changed source, Harness asks you to review the components again before starting a new request. An application already selected in Dashboard appears in its workspace. Use Dashboard to return individually selected applications to their packages.

### MCP access

Review the updated `prepare_workspace` and `list_workspaces` definitions after upgrading Core. For Core source, agents send `target: {"kind":"core"}` and omit `appId`. The short query `{"summary":true,"hasCore":true}` finds bound worktrees without inspecting Git.

Upgrade Core to 0.196.0 and agent providers to releases with reviewed tool support before upgrading Harness. Grant `apps.mcp.use` during the app update. This lets Harness discover the catalog even if no provider is running. Every Core and app tool starts disabled, including tools previously covered by a blanket grant. No previous automatic exception transfers to a new installation or a changed definition.

Open **Настройки → Инструменты MCP → Новые**. Select tools individually or in groups and review the exact changes in the separate Core confirmation window. Explicitly choosing **Отключено** acknowledges a new tool. Simply opening the list leaves it new. **Спрашивать** requires a separate Core notification and confirmation for each invocation. The prompt expires after two minutes. The catalog refreshes on startup, when opening MCP settings, after review and on manual refresh.

Each new run uses the approved names for available sources within the provider limits. Harness skips sources that exceed the request budget and checks saved revisions before replaying prepared requests. Core enforces current grants on each invocation. Unavailable sources keep their approved rules.

When Core explicitly rejects a stale MCP grant before dispatch (`403 mcp_access_denied`), the provider can refresh it once for the same call. The target, catalog and reviewed tool rule must still match. Newly enabled tools remain unavailable to the running turn. An approval is valid for one invocation only. A failed Core read returns an error to the agent. Loss of a write response still pauses the queue for inspection.

### Create or edit a profile from chat

In Harness 0.28.0, enable **Настройки → Инструменты MCP → Разрешить управление профилями через MCP** and choose **Сохранить в Harness**. Each tool initially asks for confirmation, including `profile_edit` after an upgrade. The tools become available on the next operator turn with a provider supporting `workflow.profile-management` and Core approval of `session.profile-management`. Delegation and externally launched sessions do not grant these tools.

To allow edits, open a profile in Settings, check **Разрешить агентам читать и редактировать профиль через MCP** and save. This allows access to its instructions and skills. Existing and newly created profiles start with editing disabled. Launch access is separate. Only the owner can grant either permission in Settings. After an agent changes a profile, review it and re-enable **Разрешить агентам запускать этот профиль через MCP** if needed.

1. Read `profile_list` for the current `directoryRevision` and summaries of profiles approved for editing or launch. For an edit, pass the selected `profileId` to `profile_list` to read its configuration. Launch-only profiles return a summary with `editable: false`.
2. Use `profile_options` to find approved direct connections and pass a `connectionId` to see models and efforts. A hidden connection ID appears as `null` in profile details. Use `skill_list` for installed skill IDs.
3. To create a private profile using this turn's connection and model, call `profile_create` with e.g. `{"input":{"expectedRevision":3,"profile":{"name":"Reviewer","instructions":"Check changes for regressions."}}}`.
4. To update a profile, call `profile_edit` with e.g. `{"input":{"profileId":"<id from profile_list>","expectedRevision":4,"changes":{"description":"Reviews pull requests"}}}`. Supply only the fields to change. You can set `name`, `description`, `instructions`, `connectionId`, `model`, `reasoningEffort` and `skillIds`. Use `null` to clear the effort and `[]` to clear optional skills. Leave the connection and model out to keep the saved selection.

Both writes require the latest directory revision. After a conflict or a lost response, check the saved values in `profile_list` or Settings before retrying.

### Workspace progress

The sidebar uses one authenticated event stream for the chat and folder list. Harness sends the initial list immediately, then replaces or removes individual rows after database changes commit. Tabs using the same session share one subscription to Core. If streaming fails, the browser clears stale indicators, reads a snapshot and retries with backoff.

When the sidebar connects or its linked workspaces change, Harness checks the Core inventory for workspaces completed or reopened from another client. It repeats this check once a minute while the sidebar is connected. Running or queued work blocks a new completion request. If Core already completed the workspace, Harness shows it as completed and preserves the queue. Completing all plan steps alone leaves the workspace open.

Closing the browser during completion or reopening leaves Harness processing the request. If the response is lost, Harness checks Core again. While the result remains unknown, linked chats show **Проверить и повторить**. The button checks the current state and reuses the saved request and revision if needed.

With Core 0.205.0 or later, open workspaces show settled steps over total steps and a single Git icon when available. Hover for completed and skipped counts and the PR breakdown. Marking a workspace complete hides these indicators until you reopen it. Local edits take priority over unpublished commits and PR states. A gray draft has its own icon. A purple merge requires evidence for the current code across repositories. Missing or stale evidence can show a question mark. The sidebar reads retained observations only. Workspace completion and deletion still run their own checks.

Workspace details open automatically alongside the workspace or its chat when there’s room for both. In narrow windows and compact mode, use the workspace button to open the panel.

With Core 0.197.0 or later, the inspector shows the workspace’s optional plan and refreshes it every six seconds in a visible tab. Each unfinished phase opens once work starts, including when several phases run in parallel. Completed and untouched phases stay collapsed by default. Step details start collapsed, even when a step is blocked or needs an answer. Select a step to see its result and next action. An active step shows its last reporter. A link opens the chat only when the session and provider identify a single chat in this workspace belonging to the current user. A saved assignment can outlive a session.

The panel is read-only. Agents can use Core’s five `workspace_progress_*` tools according to their existing permissions. Review new tools in **Настройки → Инструменты MCP** before enabling them. Closing a plan leaves the workspace open. Close an existing plan before completing the workspace. An unfinished plan is a warning during deletion. With Core 0.209.0, Complete checks the current code, linked PRs and active consumers, then stops the workspace’s test environments. Reopen the workspace to start them manually with their saved data. Only deletion removes the stored checklist.

### Native Codex commands

Starting with `haas.codex-provider` 0.2.0, shell commands and patches run through the host's Codex CLI. Set [command approvals](apps/codex-provider/README.md#command-approvals) on each connection in **Codex Provider → Настройки**. Core still controls MCP access. A command running with full access can use the service account's files and network directly, even when corresponding MCP tools are disabled.

Attach repositories to the workspace before sending a prompt to give Codex a stable working directory. Core grants worktree leases for each run. See [working directories and resume](apps/codex-provider/README.md#working-directories-and-resume) for worktrees acquired during a turn.

### External clients through Core

Harness 0.12.0 publishes the `agent-sessions` and `conversation-history` interfaces to Core. Use Core's MCP tools with the `haas.harness` installation and the `default` provider key. Harness validates each mediated request with Core and limits results to the authenticated administrator's own chats. Since 0.25.0, Harness also provides a read-only MCP tool for diagnostics.

- List sessions, inspect a run or request cancellation. An accepted stop remains pending until the provider confirms it.
- To start a new chat, either enable MCP launch on a profile or, in Harness 0.15.0 with Core 0.199.0 or later, approve an individual connection under **Настройки → Запуски → Запуск через MCP без профиля**. Direct access is off by default for each user. Revoking a connection invalidates its pending launches even if you grant access again.
- Call `agent_session_launch_options` with the qualified Harness provider. In `start_session`, keep that outer provider and pass either `profileId` and `profileRevision` or a `direct` object. Copy `provider` (the native agent provider), `connectionId` and `bindingRevision` from one returned connection. Set `model` to an ID from its `models` and optionally set `effort` to a value from that model's `efforts`. Omit effort when the model offers no reasoning controls.
- In Harness 0.16.0 and Core 0.200.0, use `agent_session_get` for the native session reported by `agent_run_get`. To continue an idle MCP chat at a launcher advertising `session.continue`, send `start_session` with the same outer provider, a new prompt and request UUID, and `continuation: { sessionId: ref.id, expectedRevision: revision }` from that observation. Omit profile and direct options. The result has the original conversation and a new run. Read that run's reply with `history_read`.
- Only the original MCP caller can resume a successful MCP thread. A change to consent, executor, instructions, skills or workspace, or an intervening manual turn, can prevent continuation. If you never saved general settings, chats opened with the built-in instructions from before 0.17 can resume with the current defaults. Saved instructions, including an explicit empty value, must still match the opening turn. Recheck the session after a stale revision. Harness never substitutes an empty thread.
- Use a fresh request ID for each new prompt and reuse the same ID and input on retry. No choice grants additional MCP tools or delegation.
- Upgrade Core to 0.198.0 or later before using external starts in Harness 0.14.0. Core retains the approved launch, and Harness stores only the installation-bound reference. Waiting for capacity, resuming after restart, observing the run, delivering a stop and saving outputs work without a browser login. Harness requests temporary execution credentials after a slot opens and refreshes them as needed.
- Core rechecks the original caller's access. An OAuth access-token rotation preserves the approved launch. Revocation or a changed profile can prevent an unsent opening. An uncertain submission keeps its run ID for recovery. After completion and pending output transfers, Harness releases the reference. Pre-upgrade requests cannot acquire a new grant retroactively.
- Read or search messages and fetch attachments by range. History includes tool names and outcomes, with arguments and results redacted, and run token counts when reported. Older records can use migration timestamps where original times were unavailable. Restart pagination if Core reports a stale cursor.

### Collaboration

- Pin individual prompts and replies. The pin button in the header jumps to any saved message. Pins stay local to the chat and are never added to an agent's prompt.
- Start a consultation from a message. Review the quote, ask a question and choose a profile or connection. The linked chat shares the original workspace, including write access to its worktrees. Only the quotation and question are sent. Return an excerpt to the original draft and edit it before sending.
- For agent-initiated delegation, select **Разрешить делегирование** under **Harness · Делегирование** in **Настройки → Инструменты MCP** and allow MCP launch on each eligible profile. This built-in workflow requires separate consent in Harness. Providers with Agent v2 workflow support can list approved profiles, assign work and read the assigned turn's status and answer. A delegated chat cannot delegate recursively. The user and provider concurrency limits still apply.
- Native subagents share one expandable group per provider run. Harness places it after the first recorded launch call. When the call order is unavailable, it uses the order of child messages or places the group before the final reply. Expand the group for the prompt, messages and tool summaries that the provider exposes. These observations are separate from linked Harness chats.

### Diagnostics and recovery

During dictation startup, the spinner stays visible until Harness has the selected speech connection and receives input from a live microphone. The meter appears on the first nonzero PCM sample. If an active track supplies 1.5 seconds of digital silence, **Тихо** appears with the stop button until a signal arrives. Recording includes the first audio blocks even if the connection lookup is still pending.

To investigate a slow start, enable debug messages in the browser console and filter for `[Harness] Dictation startup`. Times are milliseconds since the click. Compare `stream` (microphone access), `connected` (audio graph), `firstBlock`, `firstSignal`, `binding` (connection lookup) and `ready` or `failed`. A quiet start logs again when the signal arrives. These local messages contain timing only.

Open the chart icon in a chat for a breakdown by turn, or switch to its workspace for a session summary. The overview groups turns by provider and the model selected when the run started. Expand a turn to see available metrics and load identified requests. Counts show the number of turns contributing each metric. A missing measurement stays unknown.

Codex uses changes in thread counters, with a partial subtotal if the starting point is unknown or counters reset. Claude Code uses the final receipt, including cache reads and writes in the normalized input. It can show per-model splits inside a turn. Ollama provides evaluation counts and timings. Cache reads and reasoning are already included in input and output respectively. Request rows and model splits explain the totals without increasing them. The journal keeps at most 512 request rows per run and flags dropped rows.

The table shows execution status, repeats and the size of each argument list and result. Scissors indicate that the diagnostic copy is incomplete. They do not tell you how much the agent saw. Expand a call to load its arguments and result. The default analysis draft includes only a request and identifiers. To include excerpts, choose **Подготовить анализ вызова** inside a call. Review up to 1,500 characters per side for sensitive data before sending. Selecting a turn, a recent period or an earlier page narrows the request. The default on the latest page covers the whole chat.

Review **Harness → get_usage_statistics** in **Настройки → Инструменты MCP → Новые** and enable it before asking an agent to analyze usage. The MCP endpoint at `/api/diagnostics/mcp` checks the bearer with Core on every request and requires `mcp:read` and the administrator role. Results cover only the caller's own chats. Browser sessions alone cannot invoke it.

- Pass either `workspaceId` (Harness ID or linked Core workspace ID) or `chatId` (Harness conversation ID). With a chat, optionally specify one `turnId` or both `fromTurnId` and `toTurnId` inclusive.
- `groupBy` accepts `chat`, `turn`, `model` or `tool`. Workspace queries default to chats and chat queries to tools. The response includes full totals, the highest-usage items first and a nullable `nextOffset`. Pass it as `offset` for the next page. The default limit is 10, with a maximum of 50.
- Model totals include estimates. `reportedTokens` and `estimatedTokens` separate provider subtotals from estimates. `cachedInputTokens` is part of the input count and covers only `turnsWithCacheData`. Tool argument and result counts describe known sizes, with estimated and unknown calls counted separately. Null means no measurement is available. Never add tool counts to model usage. Repeats are counted within each chat in the selected range. Messages, tool arguments and results are excluded.

Harness stores tool text in separate SQLite tables. Choose a limit of 1–8 KiB for each new argument list and result in **Настройки → Диагностика**. At the default 8 KiB, larger values keep the first 6 KiB and last 2 KiB, shortened at UTF-8 character boundaries. Compatible providers measure the original bytes, SHA-256 digest and tokens before clipping. Older excerpts are preserved on upgrade and missing original measurements stay unknown. Backups can contain sensitive data.

Use **Настройки → Диагностика** to set a threshold of 1–3650 days (default 30). Manual cleanup requires confirmation. Optional automatic cleanup is off by default. When enabled it applies the saved threshold to existing and new data in batches of up to 32 runs per maintenance cycle. Both options remove only your diagnostic tool texts for runs that finished at least that many days ago. Replaying a cleared run cannot restore its excerpts. Ongoing runs, chats, files, workspaces, call metadata and measurements remain. The displayed size counts stored text bytes. SQLite can reuse the released space without shrinking its file. Provider history has its own retention policy.

The composer displays the context window and remaining connection limits when available. Per-call tokens combine the arguments and result. Each side identifies the source of its count (provider, local tokenizer or estimate). Provider usage for a whole turn takes precedence. When counters are missing, Harness estimates visible messages separately. Tool volume never enters the model total. The estimate excludes hidden context and is unsuitable for billing.

For recognized OpenAI models, Harness loads the matching o200k or cl100k tokenizer on demand when counters are absent. It counts complete messages up to 16 KiB each at completion. Optional tool tokenization is off by default and uses only intact payloads with matching sizes and digests. Both share a 32 KiB budget per run. Counts are stored alongside the run. Older chats are never retokenized. The fallback estimate rounds UTF-8 bytes divided by four up to the next integer.

After an interruption the worker looks up the same run and keeps the slot reserved until the provider confirms completion. **Проверить состояние** wakes the worker. When a snapshot has been shortened, Harness attempts a bounded replay through its cursor. Gaps outside the provider's retained window are marked as incomplete. Sign in again after a restart to resume reconciliation.

**Новый контекст** starts a fresh native session on the next prompt while preserving the conversation. Choose how much prior text to transfer.

The full chat and the compact assistant panel both send a plain follow-up directly to the running agent when it accepts live input. If the run is still starting or temporarily unavailable for input, Harness checks again when that run reports an update. The message remains editable until delivery starts. Earlier queued work, attached files, app context, a change of agent or a fresh session require a separate turn. A rejected message keeps its place in the queue. An uncertain delivery is checked against the original request to prevent a duplicate.

### Permissions for version 0.5

The upgrade adds the **agent-sessions** role with the **session.subagents** capability for Core-authorized workflow callbacks. It keeps the Core permission list from 0.4. The role alone never enables profile launches.

Review the changed manifest before upgrading. In addition to agent and app discovery, the new workflows require workspace and source access, reviewed MCP tool use, and reading and managing Core skills. Source access permits creating real worktrees and requesting their removal. Leave the old installation's permissions unchanged.

Grant speech permissions for voice features, environment read and management for previews, and app lifecycle for switching. Switching Core also requires `core.workspace.activate`. Core reviews MCP permissions separately from direct API permissions. The app never copies provider credentials to the browser.

## Output files

The chat shows a placeholder while the agent generates an image, then reveals the finished image once Harness has stored it. Other providers can also supply audio, video and downloadable files through Agent v2. A provider without output support continues to work for text. Harness does not invoke a separate generation API.

Harness keeps up to 16 outputs per run and 32 MiB per output. Allow enough space on the persistent data volume for the `outputs` directory. Transfers use a revalidated user session. After a restart, sign in before the provider's temporary delivery window closes (24 hours for Codex). Harness validates length and SHA-256 before saving a file and acknowledging receipt. Retries reuse the same run. Deleting a chat revokes download access and schedules file cleanup. Context transfer between native sessions carries text only.

## Open a draft from Shell

Review the Assistant role and select this installation in Shell. The Assistant v1 interface accepts text and installed app IDs. Harness validates every request with Core and keeps each handoff private to the user and calling installation. Only finalization creates a visible chat. Replaying a request returns the same chat. Deleting it prevents a replay from recreating it.

The panel opens an editable draft with the app IDs shown as plain `@app.id` references. References grant no access to the applications. Choose a connection and press Enter to send. Edits stay in the current browser tab. The saved incoming draft is consumed when a message is successfully queued. Attachments are not advertised.

After sign-in, the embedded panel verifies the parent installation and the current user through Core. It reports readiness directly to that window. The readiness message includes the current chat route and excludes draft text, chat titles and credentials.

## Preview releases

The [preview feed](https://raw.githubusercontent.com/alex-de-haas/harness/preview/apps/harness/feeds.json) is independent of Marketplace. Review the Assistant role and the required permissions before installing. On the server, set `ROOT` to the intended Core data directory. These operator commands install the [preview manifest](https://raw.githubusercontent.com/alex-de-haas/harness/preview/apps/harness/manifest.json) and plan a binding to the named channel.

```sh
base=https://raw.githubusercontent.com/alex-de-haas/harness/preview/apps/harness
hosty --data-root "$ROOT" apps install "$base/manifest.json" --runtime docker --autostart
hosty --data-root "$ROOT" apps update-source plan haas.harness --index "$base/feeds.json" --feed preview
```

Verify the destination and use the returned `planDigest` and a fresh UUID. Keep that UUID for recovery.

```sh
hosty --data-root "$ROOT" apps update-source apply haas.harness --plan "$PLAN_DIGEST" --request-id "$UUID"
hosty --data-root "$ROOT" apps health haas.harness --format json
```

The selected assistant is a Shell preference in each browser. Keep the existing selection when testing both installations.

On a runtime change, bump the version in the app manifest, image tag, Cargo package and lockfile together. On push to main, CI tests the native Linux amd64 and arm64 containers, including a restart with persisted data. Once all jobs pass, CI publishes those same images as a versioned GHCR index and advances the preview branch by fast-forward. Check anonymous image pulls after the first publication. Core checks for updates from the channel. Applying one is a separate operator action.

## Runtime

Build Harness from the repository root with Docker BuildKit. The [Codex Provider build](apps/codex-provider/README.md#build) is separate.

```sh
docker build -t harness:local .
```

For local development, point a test copy of [the manifest](apps/harness/manifest.json) at `harness:local` and install it in a test Core. Review `providers.agent` for model access and `apps.read` for validating incoming app references. Select the Docker runtime for normal operation. Grant an administrator access and configure a provider in its own application. Preserve installed image digests across restarts. Build revisions under distinct version tags and update through the normal installation workflow.

One Rust process serves the built React app, the HTTP API and the queue. Port 8080 is internal. Mount persistent writable storage at `/data`, including the SQLite WAL. The startup script drops privileges to the volume owner, using UID 10001 for a private subdirectory on root-owned mounts. Use a single instance per database. Back up the data as private conversation content. Core injects the app identity and service credentials. The process refuses to run as a different app. A restart needs a fresh authenticated visit to resume observation and queue dispatch. Grants stay out of SQLite.

The optional local development runtime needs Node 24, npm, stable Rust and the native build toolchain. Core assigns the port and data directory. No separate Node service is required at runtime.

When switching workspace components, choose `dev` for that local toolchain or `docker-dev` to build both the web client and server in Docker. Choosing a profile selects the app and refreshes the plan. To resume an interrupted preparation, choose the same profile. Allow a few minutes for the first Docker build. The checkout is mounted read-only. Docker volumes hold dependencies and build outputs. Both Docker profiles use the same entrypoint and data directory.

On an older Harness without a profile picker, configure the workspace runtime with `configure_workspace_runtime` and select the named workspace on the Harness card in Hosty Dashboard. Review any request to read the workspace source there. Switching Harness interrupts the interface, so wait for active runs to finish.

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
