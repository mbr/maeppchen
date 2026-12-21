use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use reqwest::{Client, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{oneshot, Mutex as AsyncMutex},
    time::{sleep, timeout, Instant},
};
use uuid::Uuid;

use crate::{
    remote,
    store::{GitHubPreferences, Result, Store},
};

const GH_TOKEN: &str = "https://github.com/login/oauth/access_token";
const GH_VERIFY: &str = "https://github.com/login/device";
const GH_SETUP: &str = "https://github.com/settings/apps/new";
const OPENAI_ISSUER: &str = "https://auth.openai.com";
const OPENAI_TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OPENAI_RESOURCE: &str = "https://api.openai.com/v1";
const OPENAI_SCOPE: &str = "chatgpt.tokens.use.direct";
const CALLBACK: &str = "/auth/callback";

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Github,
    Chatgpt,
}

#[derive(Clone, Default, Serialize)]
struct Progress {
    waiting: bool,
    code: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
struct Login {
    cancel: Option<(Uuid, oneshot::Sender<()>)>,
    progress: Progress,
}

#[derive(Default)]
struct Connection {
    gate: AsyncMutex<()>,
    login: Mutex<Login>,
}

pub struct Auth {
    github: Connection,
    chatgpt: Connection,
    store: Arc<Mutex<Store>>,
    accounts: Mutex<AccountStatus>,
    /// Keep configuration errors until summary generation, without falling back.
    pub summary_endpoint: Option<Result<remote::SummaryEndpoint>>,
}

#[derive(Default)]
struct AccountStatus {
    github_app: Option<GitHubAppStatus>,
    github_key: bool,
    chat_active: Option<String>,
    chat_profiles: Vec<ProfileView>,
    openai_key: bool,
}

struct GitHubAppStatus {
    client_id: String,
    login: String,
    connected: bool,
}

impl From<&GithubSession> for GitHubAppStatus {
    fn from(session: &GithubSession) -> Self {
        Self {
            client_id: session.client_id.clone(),
            login: session.login.clone(),
            connected: session.tokens.is_some(),
        }
    }
}

impl AccountStatus {
    fn update_chat(&mut self, accounts: &ChatAccounts) {
        self.chat_active = accounts.active.clone();
        self.chat_profiles = accounts
            .profiles
            .iter()
            .map(|profile| ProfileView {
                id: profile.client_id.clone(),
                label: profile.label.clone(),
                connected: profile.tokens.is_some(),
            })
            .collect();
    }
}

#[derive(Deserialize)]
struct Grant {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<u64>,
    scope: Option<String>,
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access: String,
    refresh: Option<String>,
    expires_at: Option<u64>,
}

impl Tokens {
    fn from_grant(grant: &Grant, require_expiry: bool) -> Result<Self> {
        let access = grant
            .access_token
            .clone()
            .filter(|s| !s.is_empty())
            .ok_or("The provider did not issue an access token.")?;
        let expires_at = grant
            .expires_in
            .map(|seconds| now().saturating_add(seconds));
        if require_expiry
            && (expires_at.is_none() || grant.refresh_token.as_deref().is_none_or(str::is_empty))
        {
            return Err("ChatGPT did not return a renewable session. Sign in again.".into());
        }
        Ok(Self {
            access,
            refresh: grant.refresh_token.clone(),
            expires_at,
        })
    }

    fn needs_refresh(&self) -> bool {
        self.expires_at
            .is_some_and(|expires| expires <= now().saturating_add(60))
    }
}

#[derive(Serialize, Deserialize)]
struct GithubSession {
    client_id: String,
    login: String,
    tokens: Option<Tokens>,
}

#[derive(Default, Serialize, Deserialize)]
struct ChatAccounts {
    active: Option<String>,
    profiles: Vec<ChatProfile>,
}

#[derive(Serialize, Deserialize)]
struct ChatProfile {
    client_id: String,
    subject: String,
    label: String,
    id_token: Option<String>,
    tokens: Option<Tokens>,
}

#[derive(Clone, Serialize)]
struct ProfileView {
    id: String,
    label: String,
    connected: bool,
}

#[derive(Serialize)]
pub struct Settings {
    /// Whether Keychain sign-in and sandboxed Rust analysis are supported.
    macos: bool,
    github: bool,
    openai: bool,
    /// A process-wide endpoint overrides interactive sign-in for summaries.
    summary_proxy: bool,
    codex_cli: bool,
    github_account: Option<String>,
    github_client_id: Option<String>,
    github_managed: bool,
    github_cli: bool,
    github_login: Progress,
    chatgpt_login: Progress,
    chatgpt_active: Option<String>,
    chatgpt_profiles: Vec<ProfileView>,
}

pub enum SummaryAuth {
    /// Only credentials configured for this endpoint may accompany PR data.
    Proxy {
        url: Url,
        model: String,
        key: Option<String>,
    },
    ApiKey(String),
    ChatGpt(String),
    CodexCli,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn load<T: DeserializeOwned>(key: &str) -> Result<Option<T>> {
    remote::read_keychain(key)?
        .map(|data| {
            serde_json::from_str(&data)
                .map_err(|_| "A saved account in Keychain could not be read.".into())
        })
        .transpose()
}

fn save(key: &str, data: &impl Serialize) -> Result<()> {
    let data = serde_json::to_string(data).map_err(|_| "Could not encode the session.")?;
    remote::set_credential(key, &data)
}

fn github_id(preferences: &GitHubPreferences) -> Option<String> {
    preferences
        .client_id
        .clone()
        .or_else(|| remote::env_credential("MAEPPCHEN_GITHUB_CLIENT_ID"))
        .or_else(|| option_env!("MAEPPCHEN_GITHUB_CLIENT_ID").map(str::to_owned))
}

fn quiet_record<T: DeserializeOwned>(key: &str) -> Option<T> {
    remote::read_keychain_quiet(key).and_then(|value| serde_json::from_str(&value).ok())
}

/// Opens a trusted or validated web URL in the desktop browser.
pub async fn open_browser(url: &str) -> Result<()> {
    let opener = match std::env::consts::OS {
        "macos" => "/usr/bin/open",
        "linux" => "xdg-open",
        _ => return Err("Opening links is not supported on this platform.".into()),
    };
    let status = tokio::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .status()
        .await
        .map_err(|error| format!("Could not start {opener}: {error}"))?;
    if !status.success() {
        return Err(format!("{opener} could not open your browser ({status})."));
    }
    Ok(())
}

/// Rejects sign-in before requesting tokens we cannot store securely.
fn require_browser_login(provider: Provider) -> Result<()> {
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    match provider {
        Provider::Github => Err(
            "GitHub App sign-in requires macOS Keychain. Use GitHub CLI or GITHUB_TOKEN instead."
                .into(),
        ),
        Provider::Chatgpt => Err(
            "ChatGPT sign-in requires macOS Keychain. Use Codex CLI or OPENAI_API_KEY instead."
                .into(),
        ),
    }
}

impl Auth {
    fn connection(&self, provider: Provider) -> &Connection {
        match provider {
            Provider::Github => &self.github,
            Provider::Chatgpt => &self.chatgpt,
        }
    }

    pub fn new(store: Arc<Mutex<Store>>, config_dir: &std::path::Path) -> Result<Self> {
        let github_app = quiet_record::<GithubSession>("github-session");
        {
            let db = store.lock().unwrap();
            if db.github_preferences()?.is_none() {
                let preferences = GitHubPreferences {
                    client_id: remote::read_keychain_quiet("github-client-id")
                        .or_else(|| github_app.as_ref().map(|session| session.client_id.clone())),
                    cli_account: remote::read_keychain_quiet("github-cli-account"),
                };
                db.set_github_preferences(&preferences)?;
            }
        }
        let mut accounts = AccountStatus {
            github_app: github_app.as_ref().map(GitHubAppStatus::from),
            github_key: remote::read_keychain_quiet("github").is_some(),
            ..AccountStatus::default()
        };
        if !store.lock().unwrap().use_codex_cli()? {
            accounts.update_chat(&quiet_record("chatgpt-sessions").unwrap_or_default());
            accounts.openai_key = remote::read_keychain_quiet("openai").is_some();
        }
        Ok(Self {
            github: Connection::default(),
            chatgpt: Connection::default(),
            store,
            accounts: Mutex::new(accounts),
            summary_endpoint: remote::SummaryEndpoint::load(
                config_dir,
                std::env::var_os("MAEPPCHEN_OPENAI_BASE_URL"),
            )
            .transpose(),
        })
    }

    fn github_preferences(&self) -> Result<GitHubPreferences> {
        Ok(self
            .store
            .lock()
            .unwrap()
            .github_preferences()?
            .unwrap_or_default())
    }

    fn update_github_preferences(&self, change: impl FnOnce(&mut GitHubPreferences)) -> Result<()> {
        let store = self.store.lock().unwrap();
        let mut preferences = store.github_preferences()?.unwrap_or_default();
        change(&mut preferences);
        store.set_github_preferences(&preferences)
    }

    fn github_session(&self) -> Result<Option<GithubSession>> {
        let session: Option<GithubSession> = load("github-session")?;
        self.accounts.lock().unwrap().github_app = session.as_ref().map(GitHubAppStatus::from);
        Ok(session)
    }

    fn save_github_session(&self, session: &GithubSession) -> Result<()> {
        save("github-session", session)?;
        self.accounts.lock().unwrap().github_app = Some(session.into());
        Ok(())
    }

    fn chat_accounts(&self) -> Result<ChatAccounts> {
        let active = self.store.lock().unwrap().active_chat_profile()?;
        let mut accounts: ChatAccounts = load("chatgpt-sessions")?.unwrap_or_default();
        if active.is_some() {
            accounts.active = active;
        }
        self.accounts.lock().unwrap().update_chat(&accounts);
        Ok(accounts)
    }

    fn save_chat_accounts(&self, accounts: &ChatAccounts) -> Result<()> {
        save("chatgpt-sessions", accounts)?;
        self.accounts.lock().unwrap().update_chat(accounts);
        Ok(())
    }

    pub fn load_chat_status_quietly(&self) {
        let profiles = quiet_record("chatgpt-sessions").unwrap_or_default();
        let key = remote::read_keychain_quiet("openai").is_some();
        let mut accounts = self.accounts.lock().unwrap();
        accounts.update_chat(&profiles);
        accounts.openai_key = key;
    }

    pub fn settings(&self, codex_cli: bool) -> Result<Settings> {
        let preferences = self.github_preferences()?;
        let github_id = github_id(&preferences);
        let cli = preferences.cli_account;
        let selected_chat = self.store.lock().unwrap().active_chat_profile()?;
        let github_login = self.github.login.lock().unwrap().progress.clone();
        let chatgpt_login = self.chatgpt.login.lock().unwrap().progress.clone();
        let accounts = self.accounts.lock().unwrap();
        let github = accounts
            .github_app
            .as_ref()
            .filter(|session| Some(&session.client_id) == github_id.as_ref());
        let chat_active = selected_chat.or_else(|| accounts.chat_active.clone());
        let chat_ready = accounts
            .chat_profiles
            .iter()
            .any(|profile| Some(&profile.id) == chat_active.as_ref() && profile.connected);
        let summary_proxy = self.summary_endpoint.is_some();
        Ok(Settings {
            macos: cfg!(target_os = "macos"),
            github: cli.is_some()
                || github.is_some_and(|s| s.connected)
                || accounts.github_key
                || remote::env_credential("GITHUB_TOKEN").is_some(),
            summary_proxy,
            openai: summary_proxy
                || codex_cli
                || chat_ready
                || accounts.openai_key
                || remote::env_credential("OPENAI_API_KEY").is_some(),
            codex_cli,
            github_account: cli
                .clone()
                .or_else(|| github.filter(|s| s.connected).map(|s| s.login.clone())),
            github_managed: github.is_some() && cli.is_none(),
            github_cli: cli.is_some(),
            github_client_id: github_id,
            github_login,
            chatgpt_login,
            chatgpt_active: chat_active,
            chatgpt_profiles: accounts.chat_profiles.clone(),
        })
    }

    pub async fn connect_github_cli(&self, client: &Client) -> Result<()> {
        let _guard = self.github.gate.lock().await;
        self.cancel(Provider::Github);
        let token = github_cli_token(None).await?;
        let user: GithubUser = json_response(
            client
                .get("https://api.github.com/user")
                .bearer_auth(&token)
                .header("Accept", "application/vnd.github+json"),
            "GitHub",
        )
        .await
        .map_err(|error| format!("{error} Check your GitHub CLI session with gh auth status."))?;
        self.update_github_preferences(|preferences| preferences.cli_account = Some(user.login))
    }

    pub async fn configure_github(&self, client_id: &str) -> Result<()> {
        require_browser_login(Provider::Github)?;
        let client_id = client_id.trim();
        if !valid_client_id(client_id) {
            return Err("Enter the Client ID from your GitHub App settings.".into());
        }
        let _guard = self.github.gate.lock().await;
        if github_id(&self.github_preferences()?).as_deref() != Some(client_id) {
            self.cancel(Provider::Github);
            self.update_github_preferences(|preferences| {
                preferences.client_id = Some(client_id.into())
            })?;
        }
        Ok(())
    }

    pub async fn open_github_setup(&self) -> Result<()> {
        open_browser(GH_SETUP).await
    }

    pub async fn open_github_device(&self) -> Result<()> {
        if self
            .github
            .login
            .lock()
            .expect("GitHub login")
            .progress
            .code
            .is_none()
        {
            return Err("Start GitHub sign-in before opening the verification page.".into());
        }
        open_browser(GH_VERIFY).await
    }

    pub fn cancel(&self, provider: Provider) {
        let mut login = self.connection(provider).login.lock().unwrap();
        if let Some((_, sender)) = login.cancel.take() {
            let _ = sender.send(());
        }
        login.progress = Progress::default();
    }

    pub fn start(
        self: &Arc<Self>,
        client: Client,
        provider: Provider,
        profile: Option<String>,
    ) -> Result<()> {
        require_browser_login(provider)?;
        let connection = self.connection(provider);
        let id = Uuid::new_v4();
        let (sender, receiver) = oneshot::channel();
        {
            let mut login = connection.login.lock().unwrap();
            if login.cancel.is_some() {
                return Err("A browser sign-in is already in progress.".into());
            }
            login.cancel = Some((id, sender));
            login.progress = Progress {
                waiting: true,
                ..Progress::default()
            };
        }
        let auth = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let run = async {
                match provider {
                    Provider::Github => auth.github_sign_in(&client, id).await,
                    Provider::Chatgpt => {
                        auth.chatgpt_sign_in(&client, id, profile.as_deref()).await
                    }
                }
            };
            let result = tokio::select! {
                _ = receiver => return,
                result = run => result,
            };
            let mut login = auth.connection(provider).login.lock().unwrap();
            if active(&login, id) {
                login.cancel = None;
                login.progress = Progress {
                    error: result.err(),
                    ..Progress::default()
                };
            }
        });
        Ok(())
    }

    async fn github_sign_in(&self, client: &Client, id: Uuid) -> Result<()> {
        let client_id = github_id(&self.github_preferences()?)
            .ok_or("Set the GitHub App Client ID in Settings first.")?;
        let code: DeviceCode = json_response(
            client
                .post("https://github.com/login/device/code")
                .header("Accept", "application/json")
                .form(&[("client_id", client_id.as_str())]),
            "GitHub",
        )
        .await?;
        {
            let mut login = self.github.login.lock().unwrap();
            if !active(&login, id) {
                return Ok(());
            }
            login.progress.code = Some(code.user_code);
        }
        let deadline = Instant::now() + Duration::from_secs(code.expires_in.min(1800));
        let mut interval = Duration::from_secs(code.interval.max(5));
        let grant = loop {
            if Instant::now() + interval >= deadline {
                return Err("The GitHub code expired. Start sign-in again.".into());
            }
            sleep(interval).await;
            let grant = github_grant(
                client,
                &[
                    ("client_id", &client_id),
                    ("device_code", &code.device_code),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ],
            )
            .await?;
            match grant.error.as_deref() {
                None => break grant,
                Some("authorization_pending") => {}
                Some("slow_down") => interval += Duration::from_secs(5),
                Some("access_denied") => return Err("GitHub sign-in was declined.".into()),
                Some("expired_token") => return Err("The GitHub code expired. Start sign-in again.".into()),
                _ => return Err("GitHub could not authorize this app. Check the Client ID and device flow setting.".into()),
            }
        };
        let tokens = Tokens::from_grant(&grant, false)?;
        let user: GithubUser = json_response(
            client
                .get("https://api.github.com/user")
                .bearer_auth(&tokens.access)
                .header("Accept", "application/vnd.github+json"),
            "GitHub",
        )
        .await?;
        let _guard = self.github.gate.lock().await;
        let login = self.github.login.lock().unwrap();
        if active(&login, id) {
            self.save_github_session(&GithubSession {
                client_id,
                login: user.login,
                tokens: Some(tokens),
            })?;
            self.update_github_preferences(|preferences| preferences.cli_account = None)?;
        }
        Ok(())
    }

    pub async fn github_token(&self, client: &Client) -> Result<Option<String>> {
        let _guard = self.github.gate.lock().await;
        let preferences = self.github_preferences()?;
        if let Some(login) = preferences.cli_account.as_deref() {
            return github_cli_token(Some(login)).await.map(Some);
        }
        if let Some(mut session) = self.github_session()? {
            if github_id(&preferences).as_deref() == Some(session.client_id.as_str()) {
                if let Some(tokens) = &session.tokens {
                    if !tokens.needs_refresh() {
                        return Ok(Some(tokens.access.clone()));
                    }
                    let refresh = tokens
                        .refresh
                        .as_deref()
                        .ok_or("Reconnect your GitHub account in Settings.")?;
                    let grant = github_grant(
                        client,
                        &[
                            ("client_id", &session.client_id),
                            ("refresh_token", refresh),
                            ("grant_type", "refresh_token"),
                        ],
                    )
                    .await?;
                    if grant.error.is_some() {
                        if matches!(
                            grant.error.as_deref(),
                            Some("bad_refresh_token" | "invalid_grant" | "expired_token")
                        ) {
                            session.tokens = None;
                            self.save_github_session(&session)?;
                        }
                        return Err(
                            "GitHub could not renew this session. Sign in again in Settings."
                                .into(),
                        );
                    }
                    let tokens = Tokens::from_grant(&grant, false)?;
                    let access = tokens.access.clone();
                    session.tokens = Some(tokens);
                    self.save_github_session(&session)?;
                    return Ok(Some(access));
                }
            }
        }
        Ok(remote::credential("github", "GITHUB_TOKEN"))
    }

    async fn chatgpt_sign_in(
        &self,
        client: &Client,
        id: Uuid,
        profile: Option<&str>,
    ) -> Result<()> {
        let accounts = self.chat_accounts()?;
        let returning = match profile {
            Some(profile) => Some(
                accounts
                    .profiles
                    .iter()
                    .find(|p| p.client_id == profile)
                    .ok_or("This ChatGPT account is no longer saved.")?,
            ),
            None => None,
        };
        let host = match remote::read_keychain("chatgpt-host")? {
            Some(host) => host,
            None => {
                let host = format!("urn:uuid:{}", Uuid::new_v4());
                remote::set_credential("chatgpt-host", &host)?;
                host
            }
        };
        let request = ChatLogin::listen(&host, returning).await?;
        open_browser(request.url.as_str()).await?;
        let (authorization, redirect, verifier, nonce) = request
            .receive(returning.map(|p| p.client_id.as_str()))
            .await?;
        let (status, grant) = chat_grant(
            client,
            &[
                ("grant_type", "authorization_code"),
                ("client_id", &authorization.client_id),
                ("code", &authorization.code),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect),
                ("resource", OPENAI_RESOURCE),
            ],
        )
        .await?;
        if !status.is_success() || grant.error.is_some() {
            return Err("ChatGPT could not complete sign-in. Start a new browser sign-in.".into());
        }
        if !allows_plan(grant.scope.as_deref()) {
            return Err("ChatGPT sign-in did not grant plan usage. Sign in again and allow Mäppchen to use your plan.".into());
        }
        let jwt = grant
            .id_token
            .as_deref()
            .ok_or("ChatGPT did not return an ID token.")?;
        let identity = verify_chat_identity(client, jwt, &authorization.client_id, &nonce).await?;
        if returning.is_some_and(|previous| previous.subject != identity.sub) {
            return Err("The browser signed in to a different ChatGPT account. Add it as a new account instead.".into());
        }
        let tokens = Tokens::from_grant(&grant, true)?;
        let _guard = self.chatgpt.gate.lock().await;
        let login = self.chatgpt.login.lock().unwrap();
        if active(&login, id) {
            let mut accounts = self.chat_accounts()?;
            if accounts
                .profiles
                .iter()
                .any(|p| p.client_id == authorization.client_id && p.subject != identity.sub)
            {
                return Err("This ChatGPT registration belongs to another account.".into());
            }
            let label = identity
                .email
                .or(identity.name)
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| "ChatGPT account".into());
            let profile = ChatProfile {
                client_id: authorization.client_id,
                subject: identity.sub,
                label,
                id_token: grant.id_token,
                tokens: Some(tokens),
            };
            accounts.active = Some(profile.client_id.clone());
            if let Some(saved) = accounts
                .profiles
                .iter_mut()
                .find(|p| p.client_id == profile.client_id)
            {
                *saved = profile;
            } else {
                accounts.profiles.push(profile);
            }
            self.save_chat_accounts(&accounts)?;
            if let Some(profile) = &accounts.active {
                self.store
                    .lock()
                    .unwrap()
                    .set_active_chat_profile(profile)?;
            }
        }
        Ok(())
    }

    pub async fn select_chat(&self, profile: &str) -> Result<()> {
        let _guard = self.chatgpt.gate.lock().await;
        let known = self
            .accounts
            .lock()
            .unwrap()
            .chat_profiles
            .iter()
            .any(|saved| saved.id == profile);
        if !known {
            return Err("This ChatGPT account is no longer saved.".into());
        }
        self.store.lock().unwrap().set_active_chat_profile(profile)
    }

    pub async fn summary_auth(&self, client: &Client) -> Result<SummaryAuth> {
        let _guard = self.chatgpt.gate.lock().await;
        let mut accounts = self.chat_accounts()?;
        if let Some(profile) = accounts
            .profiles
            .iter_mut()
            .find(|p| Some(&p.client_id) == accounts.active.as_ref())
        {
            if let Some(tokens) = &profile.tokens {
                if !tokens.needs_refresh() {
                    return Ok(SummaryAuth::ChatGpt(tokens.access.clone()));
                }
                let refresh = tokens
                    .refresh
                    .as_deref()
                    .ok_or("Reconnect your ChatGPT account in Settings.")?;
                let (status, grant) = chat_grant(
                    client,
                    &[
                        ("grant_type", "refresh_token"),
                        ("client_id", &profile.client_id),
                        ("refresh_token", refresh),
                        ("resource", OPENAI_RESOURCE),
                    ],
                )
                .await?;
                if grant.error.as_deref() == Some("invalid_grant")
                    || (grant.scope.is_some() && !allows_plan(grant.scope.as_deref()))
                {
                    profile.tokens = None;
                    self.save_chat_accounts(&accounts)?;
                    return Err(
                        "Reconnect your ChatGPT account in Settings to resume summaries.".into(),
                    );
                }
                if !status.is_success() || grant.error.is_some() {
                    return Err(
                        "ChatGPT could not renew this session. Try again or reconnect in Settings."
                            .into(),
                    );
                }
                let tokens = Tokens::from_grant(&grant, true)?;
                let access = tokens.access.clone();
                // Keep the ID token originally validated against this registration.
                profile.tokens = Some(tokens);
                self.save_chat_accounts(&accounts)?;
                return Ok(SummaryAuth::ChatGpt(access));
            }
        }
        remote::credential("openai", "OPENAI_API_KEY")
            .map(SummaryAuth::ApiKey)
            .ok_or_else(|| {
                "Choose Codex CLI or ChatGPT in Settings to generate the outline and file teasers."
                    .into()
            })
    }

    pub async fn disconnect(&self, client: &Client, provider: Provider) -> Result<Option<String>> {
        let connection = self.connection(provider);
        let _guard = connection.gate.lock().await;
        self.cancel(provider);
        match provider {
            Provider::Github => {
                if self.github_preferences()?.cli_account.is_some() {
                    self.update_github_preferences(|preferences| preferences.cli_account = None)?;
                    return Ok(None);
                }
                remote::set_credential("github-session", "")?;
                self.accounts.lock().unwrap().github_app = None;
                remote::set_credential("github", "")?;
                self.accounts.lock().unwrap().github_key = false;
                Ok(None)
            }
            Provider::Chatgpt => {
                let mut accounts = self.chat_accounts()?;
                let profile = accounts
                    .profiles
                    .iter_mut()
                    .find(|p| Some(&p.client_id) == accounts.active.as_ref());
                let mut warning = None;
                if let Some(profile) = profile {
                    if let Some(refresh) = profile
                        .tokens
                        .as_ref()
                        .and_then(|tokens| tokens.refresh.as_deref())
                    {
                        let response = client
                            .post("https://auth.openai.com/api/accounts/oauth/revoke")
                            .form(&[
                                ("token", refresh),
                                ("token_type_hint", "refresh_token"),
                                ("client_id", &profile.client_id),
                            ])
                            .timeout(Duration::from_secs(6))
                            .send()
                            .await;
                        if !response.is_ok_and(|r| r.status().is_success()) {
                            warning = Some("Signed out on this Mac. To revoke access remotely, disconnect Mäppchen in ChatGPT Settings.".into());
                        }
                    }
                    profile.tokens = None;
                    profile.id_token = None;
                    self.save_chat_accounts(&accounts)?;
                }
                remote::set_credential("openai", "")?;
                self.accounts.lock().unwrap().openai_key = false;
                Ok(warning)
            }
        }
    }
}

async fn github_cli_token(login: Option<&str>) -> Result<String> {
    // Finder-launched apps may not inherit the Homebrew or MacPorts shell PATH.
    #[cfg(target_os = "macos")]
    let executable = [
        "/opt/homebrew/bin/gh",
        "/usr/local/bin/gh",
        "/opt/local/bin/gh",
    ]
    .into_iter()
    .find(|path| std::path::Path::new(path).is_file())
    .unwrap_or("gh");
    #[cfg(not(target_os = "macos"))]
    let executable = "gh";
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["auth", "token", "--hostname", "github.com"])
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(login) = login {
        command.args(["--user", login]);
    }
    let output = timeout(Duration::from_secs(20), command.output())
        .await
        .map_err(|_| "GitHub CLI took too long. Check its login with gh auth status.")?
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "Install GitHub CLI (gh) to use this connection.".to_owned()
            } else {
                "Mäppchen could not start GitHub CLI.".to_owned()
            }
        })?;
    let token = String::from_utf8(output.stdout)
        .ok()
        .map(|token| token.trim().to_owned());
    if output.status.success() {
        if let Some(token) =
            token.filter(|token| !token.is_empty() && !token.chars().any(char::is_whitespace))
        {
            return Ok(token);
        }
    }
    Err(match login {
        Some(login) => format!("GitHub CLI is no longer signed in as @{login}. Run gh auth login, then reconnect in Mäppchen."),
        None => "Run gh auth login --hostname github.com in a terminal, then choose Use GitHub CLI again.".into(),
    })
}

fn active(login: &Login, id: Uuid) -> bool {
    login
        .cancel
        .as_ref()
        .is_some_and(|(current, _)| *current == id)
}

fn valid_client_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

fn allows_plan(scope: Option<&str>) -> bool {
    scope.is_some_and(|scope| scope.split_whitespace().any(|s| s == OPENAI_SCOPE))
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Deserialize)]
struct GithubUser {
    login: String,
}

async fn json_response<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    provider: &str,
) -> Result<T> {
    let response = request
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| format!("Could not reach {provider}. Check your connection."))?;
    if !response.status().is_success() {
        return Err(format!(
            "{provider} sign-in returned {}.",
            response.status()
        ));
    }
    response
        .json()
        .await
        .map_err(|_| format!("{provider} returned an unreadable sign-in response."))
}

async fn github_grant(client: &Client, parameters: &[(&str, &str)]) -> Result<Grant> {
    json_response(
        client
            .post(GH_TOKEN)
            .header("Accept", "application/json")
            .form(parameters),
        "GitHub",
    )
    .await
}

async fn chat_grant(
    client: &Client,
    parameters: &[(&str, &str)],
) -> Result<(reqwest::StatusCode, Grant)> {
    let response = client
        .post(OPENAI_TOKEN)
        .form(parameters)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| "Could not reach ChatGPT. Check your connection.")?;
    let status = response.status();
    let payload = response
        .json()
        .await
        .map_err(|_| format!("ChatGPT returned an unreadable sign-in response ({status})."))?;
    Ok((status, payload))
}

#[derive(Deserialize)]
struct Identity {
    sub: String,
    nonce: String,
    email: Option<String>,
    name: Option<String>,
}

async fn verify_chat_identity(
    client: &Client,
    token: &str,
    audience: &str,
    nonce: &str,
) -> Result<Identity> {
    let header = decode_header(token).map_err(|_| "The ChatGPT ID token is invalid.")?;
    let kid = header
        .kid
        .as_deref()
        .filter(|_| header.alg == Algorithm::RS256)
        .ok_or("The ChatGPT ID token is missing its signing key.")?;
    let keys: JwkSet = json_response(
        client.get("https://auth.openai.com/.well-known/jwks.json"),
        "ChatGPT",
    )
    .await?;
    let key = keys
        .find(kid)
        .and_then(|key| DecodingKey::from_jwk(key).ok())
        .ok_or("ChatGPT's ID token signing key was not available.")?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_audience(&[audience]);
    validation.set_issuer(&[OPENAI_ISSUER]);
    validation.set_required_spec_claims(&["iss", "aud", "sub", "exp"]);
    let identity = decode::<Identity>(token, &key, &validation)
        .map_err(|_| "Could not verify the ChatGPT sign-in response.")?
        .claims;
    if identity.nonce != nonce || identity.sub.is_empty() {
        return Err("The ChatGPT response did not match this sign-in attempt.".into());
    }
    Ok(identity)
}

struct ChatLogin {
    listener: TcpListener,
    redirect: String,
    host: String,
    state: String,
    nonce: String,
    verifier: String,
    url: Url,
}

struct Authorization {
    code: String,
    client_id: String,
}

enum Callback {
    Ignore,
    Declined,
    Authorized(Authorization),
}

impl ChatLogin {
    async fn listen(host_id: &str, returning: Option<&ChatProfile>) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| "Mäppchen could not start its local ChatGPT callback listener.")?;
        let host = listener
            .local_addr()
            .map_err(|_| "The callback address is unavailable.")?
            .to_string();
        let redirect = format!("http://{host}{CALLBACK}");
        let state = Uuid::new_v4().to_string();
        let nonce = Uuid::new_v4().to_string();
        let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize").unwrap();
        {
            let mut query = url.query_pairs_mut();
            query.extend_pairs([
                (
                    "client_id",
                    returning.map_or("dynamic_agent_client", |p| p.client_id.as_str()),
                ),
                ("ext_agent_host_id", host_id),
                ("response_type", "code"),
                ("redirect_uri", &redirect),
                (
                    "scope",
                    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
                ),
                ("resource", OPENAI_RESOURCE),
                ("state", &state),
                ("nonce", &nonce),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge),
            ]);
            match returning {
                None => {
                    query.append_pair("agent_name_hint", "Mäppchen");
                }
                Some(profile) => {
                    if let Some(hint) = &profile.id_token {
                        query.append_pair("id_token_hint", hint);
                    } else if profile.label.contains('@') {
                        query.append_pair("login_hint", &profile.label);
                    }
                }
            }
        }
        Ok(Self {
            listener,
            redirect,
            host,
            state,
            nonce,
            verifier,
            url,
        })
    }

    async fn receive(
        self,
        previous_client: Option<&str>,
    ) -> Result<(Authorization, String, String, String)> {
        let authorization = timeout(Duration::from_secs(300), async {
            loop {
                let (mut stream, _) = self.listener.accept().await.map_err(|_| "The callback listener closed unexpectedly.")?;
                let request = timeout(Duration::from_secs(2), read_http_request(&mut stream)).await
                    .ok().flatten().unwrap_or_default();
                let callback = parse_callback(&request, &self.host, &self.state, previous_client);
                let (status, body) = match callback {
                    Callback::Ignore => ("400 Bad Request", "This request did not match the sign-in attempt. Return to Mäppchen."),
                    Callback::Declined => ("200 OK", "Sign-in was canceled. You can return to Mäppchen."),
                    Callback::Authorized(_) => ("200 OK", "You can close this tab and return to Mäppchen to finish signing in."),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()
                );
                let _ = timeout(Duration::from_secs(1), stream.write_all(response.as_bytes())).await;
                match callback {
                    Callback::Ignore => (),
                    Callback::Declined => return Err("ChatGPT sign-in was declined."),
                    Callback::Authorized(authorization) => return Ok(authorization),
                }
            }
        }).await.map_err(|_| "The ChatGPT browser sign-in timed out. Start it again.")??;
        Ok((authorization, self.redirect, self.verifier, self.nonce))
    }
}

async fn read_http_request(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    let mut buffer = [0; 2048];
    loop {
        let length = stream.read(&mut buffer).await.ok()?;
        if length == 0 || request.len() + length > 16 * 1024 {
            return None;
        }
        request.extend_from_slice(&buffer[..length]);
        if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            return String::from_utf8(request).ok();
        }
    }
}

fn parse_callback(
    request: &str,
    host: &str,
    expected_state: &str,
    previous_client: Option<&str>,
) -> Callback {
    fn parse(
        request: &str,
        host: &str,
        expected_state: &str,
        previous_client: Option<&str>,
    ) -> Option<Callback> {
        let (headers, _) = request.split_once("\r\n\r\n")?;
        let mut lines = headers.split("\r\n");
        let mut request = lines.next()?.split_whitespace();
        if request.next()? != "GET" {
            return None;
        }
        let target = request.next()?;
        if !target.starts_with("/auth/callback?")
            || request.next()? != "HTTP/1.1"
            || request.next().is_some()
        {
            return None;
        }
        let mut hosts = lines.filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then_some(value.trim())
        });
        if hosts.next()? != host || hosts.next().is_some() {
            return None;
        }
        let url = Url::parse(&format!("http://{host}{target}")).ok()?;
        let query: Vec<_> = url.query_pairs().collect();
        if ["state", "code", "error", "client_id"]
            .iter()
            .any(|name| query.iter().filter(|(key, _)| key == *name).count() > 1)
        {
            return None;
        }
        let value = |name| {
            query
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_ref())
                .filter(|value| !value.is_empty())
        };
        if value("state")? != expected_state {
            return None;
        }
        if value("error").is_some() {
            return Some(Callback::Declined);
        }
        let issued_id = value("client_id");
        let client_id = match (previous_client, issued_id) {
            (Some(previous), Some(issued)) if previous != issued => return None,
            (Some(previous), _) => previous,
            (None, Some(issued)) if valid_client_id(issued) && issued != "dynamic_agent_client" => {
                issued
            }
            _ => return None,
        };
        Some(Callback::Authorized(Authorization {
            code: value("code")?.into(),
            client_id: client_id.into(),
        }))
    }
    parse(request, host, expected_state, previous_client).unwrap_or(Callback::Ignore)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_use_local_preferences_and_cached_browser_status() {
        let store = Arc::new(Mutex::new(
            Store::open(std::path::Path::new(":memory:")).unwrap(),
        ));
        let auth = Auth {
            summary_endpoint: None,
            github: Connection::default(),
            chatgpt: Connection::default(),
            store,
            accounts: Mutex::new(AccountStatus {
                chat_active: Some("oaiapp_example".into()),
                chat_profiles: vec![ProfileView {
                    id: "oaiapp_example".into(),
                    label: "Reviewer".into(),
                    connected: true,
                }],
                ..AccountStatus::default()
            }),
        };
        auth.update_github_preferences(|prefs| {
            prefs.cli_account = Some("reviewer".into());
            prefs.client_id = Some("client_example".into());
        })
        .unwrap();
        for _ in 0..3 {
            let view = auth.settings(true).unwrap();
            assert_eq!(view.github_account.as_deref(), Some("reviewer"));
            assert_eq!(view.github_client_id.as_deref(), Some("client_example"));
            assert!(view.github_cli && view.openai && view.codex_cli);
            assert_eq!(view.chatgpt_profiles[0].label, "Reviewer");
        }
        tauri::async_runtime::block_on(auth.select_chat("oaiapp_example")).unwrap();
        assert_eq!(
            auth.store
                .lock()
                .unwrap()
                .active_chat_profile()
                .unwrap()
                .as_deref(),
            Some("oaiapp_example")
        );
        auth.update_github_preferences(|prefs| prefs.cli_account = None)
            .unwrap();
        assert!(!auth.settings(false).unwrap().github_cli);
    }

    #[test]
    fn chat_login_builds_pkce_and_receives_a_loopback_callback() {
        tauri::async_runtime::block_on(async {
            let request = ChatLogin::listen("urn:uuid:example", None).await.unwrap();
            let params: std::collections::HashMap<_, _> =
                request.url.query_pairs().into_owned().collect();
            assert_eq!(params["client_id"], "dynamic_agent_client");
            assert_eq!(params["redirect_uri"], request.redirect);
            assert_eq!(params["agent_name_hint"], "Mäppchen");
            assert_eq!(params["code_challenge_method"], "S256");
            assert_eq!(
                params["code_challenge"],
                URL_SAFE_NO_PAD.encode(Sha256::digest(request.verifier.as_bytes()))
            );
            let address = request.host.clone();
            let state = request.state.clone();
            let task = tokio::spawn(request.receive(None));
            let mut stream = TcpStream::connect(&address).await.unwrap();
            let callback = format!(
                "GET {CALLBACK}?state={state}&code=test-code&client_id=oaiapp_test HTTP/1.1\r\nHost: {address}\r\n\r\n"
            );
            stream.write_all(callback.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 200 OK"));
            let (authorization, _, _, _) = task.await.unwrap().unwrap();
            assert_eq!(authorization.code, "test-code");
            assert_eq!(authorization.client_id, "oaiapp_test");
        });
    }

    #[test]
    fn callback_binds_code_to_the_expected_state_host_and_client() {
        let request = |query: &str, host: &str| {
            format!("GET /auth/callback?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n")
        };
        let host = "127.0.0.1:54321";
        let query = "state=expected&client_id=oaiapp_saved&code=one%2Btwo";
        assert!(
            matches!(parse_callback(&request(query, host), host, "expected", None),
            Callback::Authorized(Authorization { code, client_id }) if code == "one+two" && client_id == "oaiapp_saved")
        );
        assert!(matches!(
            parse_callback(&request(query, host), host, "unexpected", None),
            Callback::Ignore
        ));
        assert!(matches!(
            parse_callback(&request(query, "evil.test"), host, "expected", None),
            Callback::Ignore
        ));
        assert!(matches!(
            parse_callback(&request(query, host), host, "expected", Some("different")),
            Callback::Ignore
        ));
        assert!(matches!(
            parse_callback(
                &request("state=expected&error=access_denied", host),
                host,
                "expected",
                None
            ),
            Callback::Declined
        ));
        assert!(matches!(
            parse_callback(
                &request("state=expected&code=new", host),
                host,
                "expected",
                Some("saved")
            ),
            Callback::Authorized(_)
        ));
    }
}
