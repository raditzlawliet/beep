<h1 align="center">Beep</h1>
<p align="center">
    <em>Intuitive API Client</em>
</p>

<p align="center">
    Beep is a lightweight, cross-platform HTTP client for making API requests. Use it from the terminal or as a desktop app.
</p>

<p align="center">
  <img src="./docs/gui-preview.png" alt="Beep GUI Preview">
</p>

## Features

### Project Panel

Beep supports project folder panels to organize and manage your HTTP requests.

- Support Beep HTTP request files with `.http` or `.rest` extensions (See [Spec](./SPEC.md))
  - See [Development](./DEVELOPMENT.md) Section Spec Implementation for details
- Code <-> Form mode - Switch between code and form editor with surgical sync
- Multi-request .http files with request selector dropdown
- File overview panel (requests list + variables editor)
- Run directly from Code (using |> play button) or Form
- Go To Line/Column (Ctrl+G) in code mode, cursor position in status bar

### Variables

Use `{{name}}` anywhere in URL, query, headers, auth and body.

- **Scopes** - `// @prompt` > runtime `client.vars` > request `@var` > file `@var` > environment > collection `.beep/vars.json` (See [Spec](./SPEC.md))
- **Request-level variables** - `@key = value` lines per request, editable in the Vars tab
- **Prompt variables** - `// @prompt name [description]` asks for values before each send, `// @prompt:secret` masks the input
- **File-level variables** - `@key = value` at the top of the `.http` file
- **Environments** - `.beep/env.json` (Default) and `.beep/env.<name>.json`, picked in the title bar and remembered per project, managed in a Bruno-style Environments tab, edited in a form (enabled, description) or as JSON, active env marked in the project tree; scripts save values with `env.vars.set` (e.g. a login token)
- **Secret variables** - mark an env var secret (`"secret": true`, lock button in the env table): the value lives in an encrypted app-data file keyed by the OS keychain (Windows Credential Manager, macOS Keychain, Linux Secret Service), never in the project file; masked in the editor
- **Collection variables** - `.beep/vars.json` and `.beep/vars.<part>.json`, deeper folder wins
- **Script variables** - `client.vars` (runtime) / `env.vars` get/set from pre and post scripts
- **Dynamic variables** - `$uuid`, `$guid`, `$timestamp`, `$datetime`, `$randomInt`; `{{process.env.KEY}}` reads the project `.env`, then the OS (asks first)
- **Editor insight** - Highlight, autocomplete, hover popup with resolved value, source scope, quick edit and jump, unknown variable warning

### HTTP Request

Compose and send HTTP requests.

- **HTTP Methods** - All standard HTTP methods (GET, POST, PUT, DELETE, PATCH, HEAD, OPTIONS, Custom)
- **HTTP Version** - HTTP/1.1 and HTTP/2
- **Query Parameters** - Fully control Query Parameters
- **Authentication** - No Auth, Basic Auth, Bearer tokens
- **Headers** - Fully control Headers
- **Body Editor** - Edit request body with syntax highlighting
- **URL Encoded & Multipart Form Data Editor** - Edit form data tables, Upload files, and toggle fields individually
- **Pre and Post Scripts** - Run javascript code before and after request execution
- **Disable/Enable** - Toggle headers, query params, and form fields individually and preserve state
- **Request History** - Click-to-load history entries into form.
- **Response Viewer** - View response headers and body

### Coming soon

Features:

- Request: Cookies
- Request: Follow Redirects
- Request: Test Scripts
- Project: Save Response
- Project: Persistent History (saved per project)
- Project|Request: Individual History or Timeline by Request
- Git Integration
- Built-in AI Chat
- Built-in MCP Server
- Debugging Tools

File Supports:

- `.http` - Http Standard + Beep Extension
  - Syntax Highlighter
- `.yml` - Run/Edit Open Collection Spec
- Run/Convert cURL to Request (directly on `.http`)
- ...

Request Supports:

- GraphQL Request
- WebSocket Request
- gRPC Request
- ...

## Usage

### Desktop GUI

Run the desktop GUI based on your platform and start making requests.

#### Requirements

Desktop builds on top of Tauri, so same as Tauri requirements.

- **WebView2**

### CLI

Coming soon

### TUI

Coming soon

## Download

You can try latest pre-built binaries from the [releases page](https://github.com/raditzlawliet/beep/releases).

> v1 Stable version? When When...

## Specification

Beep use file based `.http` standard HTTP request syntax with Beep extensions. You can read the [specification](SPEC.md) for more details.

> Possible in future to read `.yaml`/`.yml`/`.json` OpenAPI specs, `.bru` Bruno specs and others related API Client specs.

## Contributors

Contributions are welcome! Check the [Issues](https://github.com/raditzlawliet/beep/issues) page or open a Pull Request.

For build instructions, architecture details, and local development, see [DEVELOPMENT.md](DEVELOPMENT.md).

<div align="center">
    <a href="https://github.com/raditzlawliet/beep/graphs/contributors">
        <img src="https://contrib.rocks/image?repo=raditzlawliet/beep" />
    </a>
</div>

## License

Apache-2.0
