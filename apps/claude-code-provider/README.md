# Claude Code Provider

Install `haas.claude-code-provider` alongside the original provider. The service runs the installed native Claude Code executable directly. It needs Git and Node 22+ for release setup. Set `HAAS_CLAUDE_BIN` to an absolute executable path if the service's PATH does not include `claude`. Startup checks the executable with a bounded version probe. The provider does not install a CLI or start a container.

Sign in to **Settings** as an administrator. Add a Claude Code token from `claude setup-token` or an Anthropic API key. Credentials live in Core's application-private secret store. The backup contains connection metadata only. Each connection has its own CLI home. Removing one deletes its private home. Existing providers, their credentials and their sessions are independent.

Commands and file changes prompt by default. Full access requires explicit confirmation per connection and runs with the host service account's privileges. MCP calls still pass through the Core admission and policy checks. A valid CLI and subscription or API account are required for live turns. Available models come from the CLI.

Native sessions use streaming JSON over standard input and output, including Core MCP requests, questions, tool status and subagents. Follow-ups wait for the next turn. No separate daemon is required.

From the repository root, use `cargo test --locked -p haas-claude-code-provider`. Tests use synthetic secrets and isolated CLI fixtures.
