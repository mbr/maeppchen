use std::{
    collections::{BTreeSet, HashSet},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use reqwest::Url;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use crate::{
    rust_source::{CARGO_PROJECT, PROJECT},
    store::Result,
};

const MAX_SOURCE: u64 = 2 * 1024 * 1024;
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub struct RustHover {
    prepared: Option<Prepared>,
}

struct Prepared {
    snapshot: i64,
    root: PathBuf,
    server: Option<Server>,
}

impl RustHover {
    pub fn clear_root(&mut self, root: &Path) {
        if let Some(prepared) = &self.prepared {
            if prepared.root == root
                || std::fs::canonicalize(root).is_ok_and(|path| path == prepared.root)
            {
                self.prepared = None;
            }
        }
    }

    pub async fn prepare(&mut self, id: i64, root: PathBuf) -> Result<()> {
        if self.prepared.as_ref().is_some_and(|prepared| {
            prepared.snapshot == id && prepared.root == root && prepared.server.is_some()
        }) {
            return Ok(());
        }
        let server = Server::start(&root).await?;
        self.prepared = Some(Prepared {
            snapshot: id,
            root,
            server: Some(server),
        });
        Ok(())
    }

    pub async fn hover(
        &mut self,
        id: i64,
        path: &str,
        line: u32,
        column: u32,
        expected: &str,
    ) -> Result<Option<String>> {
        let result = self
            .query(id, path, line, column, expected, "textDocument/hover")
            .await?;
        Ok(hover_contents(&result["contents"]))
    }

    pub async fn definition(
        &mut self,
        id: i64,
        path: &str,
        line: u32,
        column: u32,
        expected: &str,
    ) -> Result<Vec<DefinitionLocation>> {
        let result = self
            .query(id, path, line, column, expected, "textDocument/definition")
            .await?;
        let Some(prepared) = &self.prepared else {
            return Ok(vec![]);
        };
        let locations = result
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(&result));
        let mut seen = HashSet::new();
        Ok(locations
            .iter()
            .take(16)
            .filter_map(|location| definition_location(&prepared.root, location))
            .filter(|item| seen.insert((item.path.clone(), item.line)))
            .collect())
    }

    async fn query(
        &mut self,
        id: i64,
        path: &str,
        line: u32,
        column: u32,
        expected: &str,
        method: &str,
    ) -> Result<Value> {
        let Some(prepared) = self
            .prepared
            .as_mut()
            .filter(|prepared| prepared.snapshot == id)
        else {
            return Ok(Value::Null);
        };
        let relative = Path::new(path);
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Ok(Value::Null);
        }
        let Some((file, source)) = local_source(&prepared.root, &prepared.root.join(relative))
        else {
            return Ok(Value::Null);
        };
        if line == 0
            || source.lines().nth(line as usize - 1) != Some(expected)
            || column as usize >= expected.encode_utf16().count()
        {
            return Ok(Value::Null);
        }
        let uri = file_url(&file)?;
        if prepared.server.is_none() {
            prepared.server = Some(Server::start(&prepared.root).await?);
        }
        let server = prepared.server.as_mut().unwrap();
        match timeout(
            Duration::from_secs(8),
            server.query_position(method, &uri, &source, line - 1, column),
        )
        .await
        {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) if error.contains("this position") => Ok(Value::Null),
            Ok(Err(error)) => {
                prepared.server = None;
                Err(error)
            }
            Err(_) => {
                prepared.server = None;
                Err("rust-analyzer is still indexing. Try again in a moment.".into())
            }
        }
    }
}

fn local_source(root: &Path, file: &Path) -> Option<(PathBuf, String)> {
    let path = std::fs::canonicalize(file).ok()?;
    if !path.starts_with(root) || path.extension()?.to_str()? != "rs" {
        return None;
    }
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SOURCE {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    Some((path, text))
}

#[derive(Serialize)]
pub struct DefinitionLocation {
    path: String,
    line: usize,
}

fn definition_location(root: &Path, location: &Value) -> Option<DefinitionLocation> {
    let linked = location["targetUri"].as_str();
    let uri = Url::parse(linked.or_else(|| location["uri"].as_str())?).ok()?;
    let (path, source) = local_source(root, &uri.to_file_path().ok()?)?;
    let range = if linked.is_some() {
        &location["targetSelectionRange"]
    } else {
        &location["range"]
    };
    let line = usize::try_from(range["start"]["line"].as_u64()?).ok()?;
    source.lines().nth(line)?;
    Some(DefinitionLocation {
        path: path.strip_prefix(root).ok()?.to_str()?.to_owned(),
        line: line + 1,
    })
}

fn project_sources(root: &Path, project: &Value) -> Vec<PathBuf> {
    let mut roots = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    for krate in project["crates"].as_array().into_iter().flatten() {
        if let Some(path) = krate["root_module"].as_str().map(Path::new) {
            roots.insert(path.to_path_buf());
            directories.extend(path.parent().map(Path::to_path_buf));
        }
    }
    let mut visited = HashSet::new();
    let mut pending = directories.into_iter().collect::<Vec<_>>();
    while let Some(directory) = pending.pop() {
        if !visited.insert(directory.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                files.insert(path);
            }
        }
    }
    files.retain(|path| !roots.contains(path));
    let cargo_cache = root.join(".maeppchen-cargo");
    let mut roots: Vec<_> = roots.into_iter().collect();
    roots.sort_by_key(|path| path.starts_with(&cargo_cache));
    roots.into_iter().chain(files).collect()
}

fn file_url(path: &Path) -> Result<String> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| "Could not map the local file for rust-analyzer.".into())
}

fn configuration() -> Value {
    json!({
        "checkOnSave": false,
        "files": {"watcher": "client"},
        "cargo": {
            "autoreload": false,
            "buildScripts": {"enable": false},
            "extraEnv": {"CARGO_NET_OFFLINE": "true"}
        },
        "procMacro": {"enable": false},
        "hover": {
            "actions": {"enable": false},
            "links": {"enable": false},
            "memoryLayout": {"enable": false},
            "dropGlue": {"enable": false}
        }
    })
}

async fn analyzer_path(root: &Path, search: &[PathBuf]) -> Result<PathBuf> {
    if let Some(executable) = std::env::var_os("MAEPPCHEN_RUST_ANALYZER") {
        return Ok(executable.into());
    }
    if let Some(rustup) = search
        .iter()
        .map(|path| path.join("rustup"))
        .find(|path| path.is_file())
    {
        let mut command = Command::new(rustup);
        command
            .args(["which", "rust-analyzer"])
            .current_dir(root)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .kill_on_drop(true)
            .stdin(Stdio::null());
        if let Ok(Ok(output)) = timeout(Duration::from_secs(5), command.output()).await {
            if output.status.success() {
                if let Ok(path) = String::from_utf8(output.stdout) {
                    let executable = PathBuf::from(path.trim());
                    if executable.is_file() {
                        return Ok(executable);
                    }
                }
            }
        }
    }
    if let Some(executable) = search
        .iter()
        .map(|path| path.join("rust-analyzer"))
        .find(|path| path.is_file())
    {
        return Ok(executable);
    }
    Err("Install rust-analyzer with rustup component add rust-analyzer, then retry.".into())
}

// Downloaded PR source is untrusted. The generated project contains only Rust
// source and an explicit crate graph. In addition, macOS denies file writes,
// network access, and reads in user file paths outside the source cache and toolchain.
const SOURCE_SANDBOX: &str = r#"
(version 1)
(allow default)
(deny network*)
(deny file-write*)
(deny file-read-data
    (require-all
        (require-any (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp")
            (subpath "/private/var/folders") (subpath "/private/var/root")
            (subpath "/private/etc") (subpath "/opt") (subpath "/usr/local"))
        (require-not
            (require-any (literal (param "ANALYZER")) (subpath (param "SOURCE")) (subpath (param "SYSROOT"))))))
"#;

async fn local_sysroot(search: &[PathBuf]) -> Option<PathBuf> {
    let path = std::env::join_paths(search).ok()?;
    let output = timeout(
        Duration::from_secs(5),
        Command::new("rustc")
            .args(["--print", "sysroot"])
            .env("PATH", path)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8(output.stdout).ok()?;
    std::fs::canonicalize(root.trim()).ok()
}

struct Server {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    opened: HashSet<String>,
}

impl Server {
    async fn start(root: &Path) -> Result<Self> {
        crate::rust_source::require_sandbox()?;
        let mut search: Vec<_> = std::env::var_os("PATH")
            .as_deref()
            .map(std::env::split_paths)
            .into_iter()
            .flatten()
            .collect();
        search.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
        if let Some(home) = std::env::var_os("HOME") {
            search.push(PathBuf::from(home).join(".cargo/bin"));
        }
        let executable = std::fs::canonicalize(analyzer_path(root, &search).await?)
            .map_err(|_| "The rust-analyzer executable could not be found.")?;
        let sysroot = match executable.parent().and_then(Path::parent) {
            Some(path) if path.join("lib/rustlib").is_dir() => Some(path.to_path_buf()),
            _ => local_sysroot(&search).await,
        };
        let mut project: Value = serde_json::from_slice(
            &std::fs::read(root.join(CARGO_PROJECT))
                .or_else(|_| std::fs::read(root.join(PROJECT)))
                .map_err(|_| "The Rust source cache is missing its project file.")?,
        )
        .map_err(|_| "The Rust source cache has an invalid project file.")?;
        if let Some(crates) = project["crates"].as_array_mut() {
            for krate in crates {
                if let Some(path) = krate["root_module"].as_str() {
                    krate["root_module"] = json!(root.join(path));
                }
            }
        }
        if let Some(sysroot) = &sysroot {
            project["sysroot"] = json!(sysroot);
        }
        let files = project_sources(root, &project);
        let mut settings = configuration();
        settings["linkedProjects"] = json!([&project]);
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .arg("-p")
            .arg(SOURCE_SANDBOX)
            .arg("-D")
            .arg(format!("ANALYZER={}", executable.display()))
            .arg("-D")
            .arg(format!("SOURCE={}", root.display()))
            .arg("-D")
            .arg(format!(
                "SYSROOT={}",
                sysroot.as_deref().unwrap_or(root).display()
            ))
            .arg(executable);
        command
            .current_dir(root)
            .kill_on_drop(true)
            .env("CARGO_NET_OFFLINE", "true")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Ok(path) = std::env::join_paths(search) {
            command.env("PATH", path);
        }
        let mut child = command
            .spawn()
            .map_err(|_| "Mäppchen could not start rust-analyzer.")?;
        let stdin = child
            .stdin
            .take()
            .ok_or("rust-analyzer input is unavailable.")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("rust-analyzer output is unavailable.")?;
        let mut server = Self {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            opened: HashSet::new(),
        };
        let uri =
            Url::from_directory_path(root).map_err(|_| "Invalid Rust workspace directory.")?;
        timeout(
            Duration::from_secs(15),
            server.request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": uri.as_str(),
                    "workspaceFolders": [{"uri": uri.as_str(), "name": "Mäppchen PR source"}],
                    "capabilities": {
                        "general": {"positionEncodings": ["utf-16"]},
                        "textDocument": {"hover": {"contentFormat": ["markdown", "plaintext"]}, "definition": {"linkSupport": true}}
                    },
                    "initializationOptions": settings
                }),
            ),
        )
        .await
        .map_err(|_| "rust-analyzer did not initialize in time.")??;
        server.notify("initialized", json!({})).await?;
        // The cache is immutable, so Mäppchen supplies file notifications directly.
        // This also loads nested modules when the sandboxed server's directory scan
        // finishes without populating its virtual file system.
        for batch in files.chunks(384) {
            let changes: Vec<_> = batch
                .iter()
                .filter_map(|path| Some(json!({"uri": file_url(path).ok()?, "type": 1})))
                .collect();
            server
                .notify(
                    "workspace/didChangeWatchedFiles",
                    json!({"changes": changes}),
                )
                .await?;
        }
        Ok(server)
    }

    async fn query_position(
        &mut self,
        method: &str,
        uri: &str,
        text: &str,
        line: u32,
        column: u32,
    ) -> Result<Value> {
        if self.opened.insert(uri.to_owned()) {
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {"uri": uri, "languageId": "rust", "version": 1, "text": text}
                }),
            )
            .await?;
        }
        self.request(
            method,
            json!({
                "textDocument": {"uri": uri}, "position": {"line": line, "character": column},
            }),
        )
        .await
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let message = self.read().await?;
            if let Some(method) = message["method"].as_str() {
                if !message["id"].is_null() {
                    let result = if method == "workspace/configuration" {
                        let length = message["params"]["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![configuration(); length])
                    } else {
                        Value::Null
                    };
                    self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }))
                        .await?;
                }
            } else if message["id"].as_u64() == Some(id) {
                if !message["error"].is_null() {
                    return Err(
                        "rust-analyzer could not analyze this position. Try hovering again.".into(),
                    );
                }
                return Ok(message["result"].clone());
            }
        }
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let bytes = serde_json::to_vec(&message)
            .map_err(|_| "Could not encode the language server request.")?;
        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
        self.stdin
            .write_all(header.as_bytes())
            .await
            .map_err(|_| "rust-analyzer disconnected.")?;
        self.stdin
            .write_all(&bytes)
            .await
            .map_err(|_| "rust-analyzer disconnected.")?;
        self.stdin
            .flush()
            .await
            .map_err(|_| "rust-analyzer disconnected.".into())
    }

    async fn read(&mut self) -> Result<Value> {
        let mut size = None;
        loop {
            let mut line = String::new();
            let count = self
                .stdout
                .read_line(&mut line)
                .await
                .map_err(|_| "Could not read rust-analyzer output.")?;
            if count == 0 {
                return Err(
                    "rust-analyzer exited. Check that the tool is installed for this checkout."
                        .into(),
                );
            }
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("Content-Length") {
                    size = value.trim().parse::<usize>().ok();
                }
            }
        }
        let size = size
            .filter(|size| *size <= MAX_MESSAGE)
            .ok_or("Invalid rust-analyzer message size.")?;
        let mut bytes = vec![0; size];
        self.stdout
            .read_exact(&mut bytes)
            .await
            .map_err(|_| "rust-analyzer ended an incomplete message.")?;
        serde_json::from_slice(&bytes).map_err(|_| "Invalid rust-analyzer message.".into())
    }
}

fn hover_contents(contents: &Value) -> Option<String> {
    let text = if let Some(values) = contents.as_array() {
        values
            .iter()
            .filter_map(hover_contents)
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        let value = contents
            .as_str()
            .or_else(|| contents["value"].as_str())
            .unwrap_or_default();
        if let Some(language) = contents["language"].as_str() {
            format!("```{language}\n{value}\n```")
        } else {
            value.to_owned()
        }
    };
    (!text.trim().is_empty()).then(|| text.chars().take(8_000).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_both_standard_hover_content_shapes() {
        assert_eq!(
            hover_contents(
                &json!({"kind":"markdown","value":"```rust\nfn f() -> u32\n```\nDocumentation"})
            ),
            Some("```rust\nfn f() -> u32\n```\nDocumentation".into())
        );
        assert_eq!(
            hover_contents(&json!(["type", {"language":"rust","value":"u32"}])),
            Some("type\n\n```rust\nu32\n```".into())
        );
    }

    #[test]
    fn definition_location_accepts_both_shapes_and_only_reads_cached_source() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap();
        let cache = path.join("cache");
        std::fs::create_dir(&cache).unwrap();
        let inside = cache.join("types.rs");
        let outside = path.join("outside.rs");
        for file in [&inside, &outside] {
            std::fs::write(file, "// Type\npub struct Example;\n").unwrap();
        }
        let range = json!({"start":{"line":1,"character":11},"end":{"line":1,"character":18}});
        let uri = file_url(&inside).unwrap();
        for item in [
            json!({"uri":uri,"range":range}),
            json!({"targetUri":uri,"targetSelectionRange":range}),
        ] {
            let definition = definition_location(&cache, &item).unwrap();
            assert_eq!(definition.path, "types.rs");
            assert_eq!(definition.line, 2);
        }
        assert!(definition_location(
            &cache,
            &json!({"uri":file_url(&outside).unwrap(),"range":range})
        )
        .is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a locally installed rust-analyzer"]
    fn gets_type_information_from_rust_analyzer() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(directory.path())
                .unwrap()
                .join("head");
            let line = "pub fn make_number() -> helper::Number { helper::double(19) }";
            crate::rust_source::cache_archive(
                &root,
                &crate::rust_source::tests::fixture_archive(),
                &["src/lib.rs".into()],
            )
            .unwrap();
            let mut hover = RustHover::default();
            hover.prepare(1, root).await.unwrap();
            for _ in 0..20 {
                match hover.hover(1, "src/lib.rs", 1, 33, line).await {
                    Ok(Some(text))
                        if text.contains("A number from a nested module")
                            && text.contains("u32") =>
                    {
                        let definitions = hover
                            .definition(1, "src/lib.rs", 1, 33, line)
                            .await
                            .unwrap();
                        assert!(definitions.iter().any(|item| {
                            item.path.ends_with("helper/src/types.rs") && item.line == 2
                        }));
                        let method_line = "pub fn use_method() -> u32 { helper::Counter.value() }";
                        for (number, source, symbol, target, docs) in [
                            (1, line, "double", 4, "Double the input."),
                            (2, method_line, "value", 8, "Return the current value."),
                        ] {
                            let column = source.find(symbol).unwrap() as u32;
                            let signature = hover
                                .hover(1, "src/lib.rs", number, column, source)
                                .await
                                .unwrap()
                                .unwrap();
                            assert!(signature.contains(&format!("fn {symbol}")));
                            assert!(signature.contains(docs));
                            let definitions = hover
                                .definition(1, "src/lib.rs", number, column, source)
                                .await
                                .unwrap();
                            assert!(definitions.iter().any(|item| {
                                item.path.ends_with("helper/src/types.rs") && item.line == target
                            }));
                        }
                        return;
                    }
                    Ok(_) => {}
                    Err(error)
                        if error.contains("this position") || error.contains("still indexing") => {}
                    Err(error) => panic!("{error}"),
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            panic!("rust-analyzer did not resolve the type from the nested dependency module");
        });
    }
}
