# Mäppchen

Mäppchen is a macOS and Linux app for reviewing GitHub pull requests offline. Download a PR while connected, read and annotate it on the go, then publish your saved feedback to GitHub when you reconnect.

This fork of [ystade/maeppchen](https://github.com/ystade/maeppchen) uses the same application ID and review library as upstream. Set `MAEPPCHEN_DATA_DIR` to an empty directory to try it with separate review data.

## Install

### Nix

On Linux or macOS (x86-64 or ARM64), run `nix run github:mbr/maeppchen`. To build from a checkout, use `nix build`. The default package provides `bin/maeppchen` and a Linux desktop entry or a macOS app under `Applications/`. It is also available as `packages.${system}.maeppchen`.

The Nix package supplies Git and GitHub CLI without relying on your shell's `PATH`. On macOS, use `nix build .#maeppchen-with-rust` to include Cargo, `rustc` and `rust-analyzer` for Rust hints and dependency downloads. Neither package includes Codex CLI.

### Home Manager

Add `inputs.maeppchen.url = "github:mbr/maeppchen";` to your flake and import the module in your Home Manager configuration:

```nix
{ inputs, config, ... }:
{
  imports = [ inputs.maeppchen.homeManagerModules.default ];
  programs.maeppchen = {
    enable = true;
    openai = {
      baseUrl = "https://api.openai.com/v1";
      model = "gpt-4.1-mini";
      apiKeyFile = "${config.home.homeDirectory}/.secrets/maeppchen";
    };
  };
}
```

Pass `inputs` via `extraSpecialArgs` if your module does not already receive it. On macOS, set `programs.maeppchen.enableRust = true;` to bundle the optional Rust tools. This defaults to `false`.

Omit `openai` to keep using the provider selected in the app. For a compatible server, set `baseUrl` without `/chat/completions` and choose a model. For a keyless server, omit both key options. `apiKey` defaults to `""`, so the app sends no authorization header.

Use `apiKeyFile` with an absolute string path to a file outside the Nix store containing just the bearer token. The app reads it each time you generate a summary. Alternatively, set `apiKey` directly. **This stores the plaintext key in the Nix store and in the app's `summary.json`.** Do not set both options.

Restart the app after switching configurations. The settings apply to desktop and terminal launches. A launch override via `MAEPPCHEN_OPENAI_BASE_URL` replaces the entire configuration and never uses its key.

### Linux

For development without Nix, install the [Tauri Linux prerequisites](https://v2.tauri.app/start/prerequisites/), Git and `xdg-utils`. Run `npm ci` and `npm run dev` in a checkout. For private PRs and publishing, use GitHub CLI or `GITHUB_TOKEN`. Browser-based sign-in requires macOS Keychain. Rust hints and definition lookup require the macOS sandbox.

Use `Ctrl` instead of `Command` for search and `Alt` instead of `Option` for navigation. The review library lives in `$XDG_DATA_HOME/io.github.ystade.maeppchen` (by default `~/.local/share/io.github.ystade.maeppchen`).

### macOS

1. For the original macOS version, download `Maeppchen-macOS-universal.dmg` from [upstream releases](https://github.com/ystade/maeppchen/releases). The universal build supports Apple silicon and Intel Macs.
2. Open the disk image and drag **Mäppchen** to **Applications**.
3. Open **Mäppchen** from **Applications**. GitHub builds use an ad-hoc signature and are shipped without Apple notarization. If macOS blocks the app and you trust the download, follow Apple’s instructions for opening it from **System Settings → Privacy & Security**. [Apple’s guide to opening apps safely](https://support.apple.com/en-us/102445)

You can also [build Mäppchen from source](#develop-and-test).

## Review your first PR

1. **Connect GitHub.** Open **Settings → Use GitHub CLI** to use your existing GitHub account. If needed, install [GitHub CLI](https://cli.github.com/) and run `gh auth login --hostname github.com` first. You can download public PRs without signing in. Publishing and private repositories need GitHub access.
2. **Download while online.** Paste a `github.com` PR URL and click **Download PR**. The regular download saves the description and diff. Open **Optional extras** to prepare the additional data you want offline. Mäppchen remembers those choices for the next PR.
3. **Review offline.** Reopen the PR from **Downloaded reviews**. Jump to a file from the tree, search with **⌘F**, and mark reviewed files **Viewed**. Click a line number to comment, or drag across line numbers to select a range. Click **Comment** to save it as Markdown feedback in your local draft.
4. **Publish when connected.** Open **Draft review**, enter an overall summary, and choose **Comment**, **Approve**, or **Request changes**. Click **Done**, then use the publish button. Mäppchen selects **Comment** automatically on your own PRs.

## What you can review offline

| Feature | How to use it |
| --- | --- |
| **Saved PR description and diff** | Open **Description** beside the title. Choose an Ayu Dark–inspired **Split** or **Unified** diff. The split panes scroll horizontally independently, and the divider is resizable. Small edits highlight the changed words within each line. |
| **Navigation and progress** | Jump through the directory tree and collapse files or folders. **Viewed** marks and collapses a file. The top bar shows additions, deletions, and how many files and changed lines you’ve reviewed. Mäppchen restores your reading position and folding when you reopen a PR. |
| **Full file context** | Download this extra to expand unchanged lines above and below hunks offline. Use the arrows in the hunk header. You can also expand a file online to cache its context individually. |
| **PR commit history** | Download this extra to switch between commits and compare ranges offline, including ranges you haven’t opened before. The comparison picker also offers **Full PR** and **Since my last review**. |
| **GitHub review threads** | Download this extra to read existing inline and file discussions, draft replies, and queue thread resolutions or reopenings offline. |
| **GitHub mention suggestions** | Download this extra to find people by GitHub username or display name while typing `@` offline. Use the arrow keys and Enter or Tab, or click a result to insert `@username`. |
| **AI outline and file teasers** | Generate an optional PR outline and a short description of each changed file while connected. The results are available offline. |
| **Rust hints and dependencies** | Prepare the PR’s Rust sources and dependencies while connected for offline type hovers and definition navigation. |

Click the offline status near the PR title to open **Offline readiness**. It shows what’s saved and lets you prepare extras for an existing download. The library shows separate indicators for a saved PR and a saved AI outline.

Mäppchen attempts to recover missing text patches from GitHub’s full PR diff. Binary files and files without an available text patch appear with the metadata GitHub supplies. GitHub lists up to 3,000 changed files per PR. Full file context supports UTF-8 text up to 2 MB per file.

### Compare revisions

- Choose **Full PR** to review the changes against the PR’s base. Use this view to mark files **Viewed** or leave a file-wide comment.
- Choose **Since my last review** to compare against the most recent earlier downloaded revision you marked done or published.
- Choose a **Base commit** or a **Base commit** and **End commit** to compare specific revisions. You can enter a base SHA when it isn’t listed. Mäppchen saves comparisons opened online individually. With **PR commit history** downloaded, comparisons within the saved history work offline. Git and GitHub **Contents** read access are required for fetching private history.
- You can comment in a comparison when Mäppchen can map the selected lines back to the **Full PR** diff. Use **Full PR** for feedback that needs a different anchor.

### Draft and publish feedback

- **Line and range comments.** Click a line number or drag across line numbers on the same side of a hunk. Shift-click also selects the other endpoint. Use **Comment** to finish the draft and preview the Markdown. Saved comments can be edited or deleted before publishing.
- **Suggestions and file comments.** Use **Add suggestion** on the After side to propose replacement text. Mäppchen previews a saved suggestion as a diff. Use **Comment on file** in a file’s header to open a file-wide discussion.
- **Threads and mentions.** A speech bubble in the tree marks an existing discussion, and a pencil marks your draft feedback. Open threads from a line, a file header, or **Review threads**. You can draft replies and queue **Resolve thread** or **Reopen thread** offline. The mention picker draws from repository assignees, the PR author, and cached commenters. If you skip the download option, the first online lookup caches suggestions for that PR.
- **Review completion.** **Draft review** lists your saved feedback and lets you jump back to it. **Done** marks the downloaded revision complete when the summary has text and **Mark review done when I press Done** is checked. After the first completion, use **Review done** to toggle that state. Completion is local to the downloaded revision.
- **One publish action.** Mäppchen submits the summary and inline comments as a GitHub review, sends file comments as file discussions, and syncs queued replies and thread status changes. Thread status changes alone can be synced without a summary. GitHub applies your account’s permissions to each operation. If delivery is uncertain, use **Check GitHub**. Feedback GitHub hasn’t confirmed stays in Mäppchen.
- **Refresh safely.** **Refresh PR** checks for new commits and refreshes review threads if you previously downloaded them. Mäppchen keeps Viewed marks for unchanged files and moves drafts whose anchors match unambiguously. Use **Place draft** for comments that need a new anchor, and **Offline readiness** to prepare extras for the new revision.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| **⌘F** | Search the full diff, including collapsed files and offscreen hunks. |
| **Enter** / **Shift+Enter** | Move to the next or previous search result. |
| **⌥↓** | Jump to the next unviewed file. |
| **⌥⇧↓** | Mark the current file Viewed and advance. |
| **⌥→** | Jump to the next draft or cached unresolved thread. |
| **⌘-click** | Peek at a Rust definition when language support is prepared. |
| **Esc** | Dismiss search, mention suggestions, or the definition popup when it’s active. |

## Account and language settings

### GitHub access

**GitHub CLI** uses your existing repository access. Mäppchen remembers the connected account even if you switch accounts in the CLI. Your organization’s OAuth and SSO rules apply. **Disconnect CLI** detaches Mäppchen and keeps the CLI session available. [GitHub CLI authentication](https://cli.github.com/manual/gh_auth_login) · [Organization OAuth restrictions](https://docs.github.com/en/organizations/managing-oauth-access-to-your-organizations-data/about-oauth-app-access-restrictions)

The optional **GitHub App setup** supports browser device sign-in. Register a GitHub App with **Device Flow** enabled, grant **Pull requests → Read and write**, and install it on the repositories you want to review. Add **Contents → Read** for private history, file contents, and Rust source. Paste the public Client ID into Mäppchen, choose **Sign in with GitHub**, and enter the displayed code in the browser. A custom build can set `MAEPPCHEN_GITHUB_CLIENT_ID` at build time. [Register a GitHub App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/registering-a-github-app)

### AI outlines

To use a keyless OpenAI-compatible proxy such as LiteLLM, set the API base URL and model in the launch environment:

```sh
MAEPPCHEN_OPENAI_BASE_URL=http://localhost:4000/v1 \
MAEPPCHEN_OPENAI_MODEL=reviewer \
maeppchen
```

The app appends `/chat/completions` and requests JSON output. Use HTTPS or a trusted private network. While the override is set, summaries use only this server. They never forward `OPENAI_API_KEY` or account credentials, and a failed request does not fall back to OpenAI. Unset the base URL and restart the app to restore the previous provider.

Choose **Settings → Use Codex CLI** to use your existing Codex CLI sign-in. If needed, run `codex login` and sign in with ChatGPT. In Codex CLI mode, Mäppchen provides PR excerpts in a temporary workspace and disables shell, browser, and connected app tools. Alternatively, **Continue with ChatGPT** opens browser sign-in for eligible accounts. Account usage limits apply. Developers can also supply `OPENAI_API_KEY` in the launch environment. [Codex CLI authentication](https://developers.openai.com/codex/auth)

Generating an outline sends the PR title, description, paths, and excerpts of changed lines to the selected AI provider. Check your organization’s rules before generating an outline for a private PR.

### Rust hints and definitions

Install the language server with `rustup component add rust-analyzer`, then download **Rust hints and dependencies**. Mäppchen prepares source for the PR head without an existing checkout. Hover over an identifier on the **After** side for type information or documentation. **⌘-click** to peek at a definition. In the popup you can scroll, hover, follow another definition, or click **Back** to restore the previous definition and its scroll position.

Mäppchen uses Cargo metadata to resolve dependencies while connected and saves them in an isolated cache. If dependency fetching fails, project-only hints may still work. Types that require generated code, build scripts, or procedural macros can be unavailable.

## Local storage and deletion

- **SQLite** stores the downloaded PRs, review drafts, mention suggestions, progress, and cached context at `~/Library/Application Support/io.github.ystade.maeppchen/maeppchen.sqlite3`.
- **Git history** lives under `~/Library/Application Support/io.github.ystade.maeppchen/git-history`. Cached **Rust source and dependencies** live under `~/Library/Caches/io.github.ystade.maeppchen/rust-sources`.
- **Browser sign-in secrets** are in macOS Keychain. In GitHub CLI mode, Mäppchen remembers the account in SQLite and reads the CLI credential when it needs GitHub. Developers can also use `GITHUB_TOKEN` in the launch environment.
- Drafts stay local until published. Use the **trash** icon beside a PR to remove its downloaded revisions, drafts, and associated caches. A Rust revision shared by another downloaded PR stays until its last review is deleted. Published reviews remain on GitHub.

## Develop and test

With Nix, enter `nix develop` and run `npm test` and `cargo test --manifest-path src-tauri/Cargo.toml --locked`. The Nix build embeds the frontend directly and does not require `npm ci`.

For a conventional macOS build, install Xcode Command Line Tools, [Rust via rustup](https://rustup.rs/), and [Node.js 24](https://nodejs.org/). [Tauri macOS prerequisites](https://v2.tauri.app/start/prerequisites/)

```sh
xcode-select --install
git clone https://github.com/mbr/maeppchen.git
cd maeppchen
npm ci
npm run dev
```

```sh
npm test
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
npm run build
npm run build:dmg
```

`npm run build` writes `Mäppchen.app` under `src-tauri/target/release/bundle/macos/`. `npm run build:dmg` puts the installer under `src-tauri/target/release/bundle/dmg/`. For a universal DMG, run:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
npm run build:dmg -- --target universal-apple-darwin -- --locked
```

The Rust integration tests use loopback networking. The optional rust-analyzer integration test can be run with `cargo test --manifest-path src-tauri/Cargo.toml --locked -- --include-ignored` after you install rust-analyzer. Set `MAEPPCHEN_DATA_DIR` before launching to isolate the app’s data and cache during manual testing.

The frontend is plain JavaScript and CSS in `frontend/`. The Tauri commands, GitHub integration, language support, and SQLite persistence live in `src-tauri/src/`. For a manual smoke test, download a PR in a test repo, disconnect, save feedback on both sides of the diff, quit and reopen Mäppchen, then reconnect and publish. Confirm both inline comments appear under one review on GitHub.

## CI and releases

GitHub Actions is disabled in this fork. Upstream, the [macOS CI workflow](.github/workflows/macos.yml) runs on PRs and pushes to `main`. It runs the frontend and Rust tests, builds the universal DMG, and verifies the app signature, binary architectures, and disk image. Each successful run offers **Maeppchen-macOS-universal** under **Artifacts**. A matching version tag such as `v0.2.0` also publishes the DMG in [GitHub Releases](https://github.com/ystade/maeppchen/releases).

For a new release, update the version in `package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json`. Commit the version update, then push a matching `v` tag.

## License

Mäppchen is distributed under the [MIT License](LICENSE).
