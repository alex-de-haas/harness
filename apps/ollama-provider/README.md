# Ollama Provider

`haas.ollama-provider` connects to an existing Ollama server over HTTP. Release setup needs Git and Node 22+. It never downloads models or manages the server process. A fresh installation starts with a connection to `http://127.0.0.1:11434`. Start Ollama and install a local chat model on that server. Cloud aliases are excluded. The provider lists available models and checks capabilities on the server.

Administrators can add servers in **Settings**. Use a server origin without `/api`, a query string or embedded credentials. For a bearer key, use HTTPS or a loopback address. Core stores the key separately. Backups contain only settings. To replace a server URL or a key, create a new connection.

The provider journals conversation state in SQLite, streams replies and supports approved Core tools. Follow-ups wait for the next turn. File tools work in leased worktrees. Edits require approval and a fresh lease check. The adapter does not expose a general-purpose command shell.

From the repository root, use `cargo test --locked -p haas-ollama-provider`. Tests use a local HTTP fixture and temporary worktrees.
