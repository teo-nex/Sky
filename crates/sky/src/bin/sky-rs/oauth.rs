//! ChatGPT native-app PKCE flow. Endpoints are fixed, never supplied by model output.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::{Client, Url};
use ring::{digest, signature};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use super::oauth_store::Session;

const ISSUER: &str = "https://auth.openai.com";
const API: &str = "https://api.openai.com/v1";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

pub fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Cannot start OAuth runtime".into())
}

fn client() -> Result<Client, String> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|_| "Cannot initialize OAuth TLS".into())
}

async fn document(request: reqwest::RequestBuilder) -> Result<Value, String> {
    let mut response = request.send().await.map_err(|_| "Cannot reach OpenAI")?;
    if !response.status().is_success() {
        return Err(format!("OpenAI HTTP {}", response.status().as_u16()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Cannot read OpenAI reply")?
    {
        if chunk.len() > 2_000_000 - data.len() {
            return Err("Oversized OpenAI reply".into());
        }
        data.extend_from_slice(&chunk);
    }
    if data.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&data).map_err(|_| "Invalid OpenAI JSON".into())
}

fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|v| v.as_secs())
        .map_err(|_| "Invalid clock".into())
}

fn random() -> Result<String, String> {
    let mut bytes = [0; 48];
    getrandom::getrandom(&mut bytes).map_err(|_| "Secure randomness unavailable")?;
    Ok(B64.encode(bytes))
}

fn string<'a>(obj: &'a Value, key: &str) -> Result<&'a str, String> {
    obj[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing OAuth field {key}"))
}

fn checked_tokens(data: &Value, initial: bool) -> Result<Value, String> {
    if !string(data, "token_type")?.eq_ignore_ascii_case("bearer") {
        return Err("Expected bearer token".into());
    }
    let mut update = json!({});
    for key in ["access_token", "refresh_token"] {
        let token = string(data, key)?;
        if !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Invalid OAuth token".into());
        }
        update[key] = json!(token);
    }
    let ttl = data["expires_in"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or("Invalid token lifetime")?;
    update["expires_at"] = json!(now()?.checked_add(ttl).ok_or("Invalid expiry")?);
    if initial || data.get("scope").is_some() {
        let scopes: Vec<_> = string(data, "scope")?.split_ascii_whitespace().collect();
        if !["resource.invoke", "chatgpt.tokens.use.direct"]
            .iter()
            .all(|s| scopes.contains(s))
        {
            return Err("ChatGPT plan scopes were not granted".into());
        }
        update["scopes"] = json!(scopes);
    }
    Ok(update)
}

fn identity(jwt: &str, keys: &Value, client_id: &str, nonce: &str) -> Result<String, String> {
    let bad = "Invalid OpenAI ID token";
    let parts: Vec<_> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err(bad.into());
    }
    let decode = |s: &str| B64.decode(s).map_err(|_| bad);
    let header: Value = serde_json::from_slice(&decode(parts[0])?).map_err(|_| bad)?;
    let kid = string(&header, "kid")?;
    if header["alg"] != "RS256" {
        return Err(bad.into());
    }
    let mut matches = keys["keys"].as_array().ok_or(bad)?.iter().filter(|k| {
        k["kid"] == kid
            && k["kty"] == "RSA"
            && k.get("use").is_none_or(|v| v == "sig")
            && k.get("alg").is_none_or(|v| v == "RS256")
    });
    let key = matches.next().ok_or(bad)?;
    if matches.next().is_some() {
        return Err(bad.into());
    }
    let rsa = signature::RsaPublicKeyComponents {
        n: decode(string(key, "n")?)?,
        e: decode(string(key, "e")?)?,
    };
    let (signed, _) = jwt.rsplit_once('.').ok_or(bad)?;
    rsa.verify(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &decode(parts[2])?,
    )
    .map_err(|_| bad)?;
    let claims: Value = serde_json::from_slice(&decode(parts[1])?).map_err(|_| bad)?;
    let aud = &claims["aud"];
    let permitted = aud == client_id
        || aud.as_array().is_some_and(|ids| {
            ids.iter().any(|v| v == client_id) && (ids.len() == 1 || claims["azp"] == client_id)
        });
    if !permitted
        || claims.get("azp").is_some_and(|v| v != client_id)
        || claims["iss"] != ISSUER
        || claims["nonce"] != nonce
        || claims["exp"].as_u64().unwrap_or(0) <= now()?
    {
        return Err(bad.into());
    }
    Ok(string(&claims, "sub")?.into())
}

fn open_browser(url: &Url) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/open");
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("/usr/bin/xdg-open");
    #[cfg(windows)]
    let mut cmd = {
        let root = std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?;
        let mut cmd = Command::new(Path::new(&root).join("System32/rundll32.exe"));
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    let mut child = cmd
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot open sign-in browser; use a desktop session")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

async fn callback(
    socket: &mut TcpStream,
    host: &str,
    state: &str,
) -> Option<BTreeMap<String, String>> {
    let mut buf = Vec::new();
    let mut part = [0u8; 1024];
    let target = loop {
        let n = socket.read(&mut part).await.ok()?;
        if n == 0 || buf.len() + n > 16384 {
            return None;
        }
        buf.extend_from_slice(&part[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        if req.parse(&buf).ok()?.is_complete() {
            let mut hosts = req
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("host"));
            if req.method != Some("GET")
                || hosts.next()?.value != host.as_bytes()
                || hosts.next().is_some()
            {
                return None;
            }
            break req.path?.strip_prefix("/auth/callback?")?.to_owned();
        }
    };
    let url = Url::parse(&format!("http://{host}/auth/callback?{target}")).ok()?;
    let mut fields = BTreeMap::new();
    for (name, val) in url.query_pairs() {
        if fields.len() >= 20 || fields.insert(name.into_owned(), val.into_owned()).is_some() {
            return None;
        }
    }
    if !bool::from(fields.get("state")?.as_bytes().ct_eq(state.as_bytes()))
        || !(fields.contains_key("code") || fields.contains_key("error"))
    {
        return None;
    }
    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to Sky to finish.").await;
    Some(fields)
}

pub async fn login(base: &Path, change: bool) -> Result<(), String> {
    let session = Session::open(base)?;
    let mut current = session.load()?;
    if change {
        if current["refresh_token"].is_string() {
            return Err("Sign out before changing accounts".into());
        }
        current = json!({});
    }
    let (state, nonce, verifier) = (random()?, random()?, random()?);
    let challenge = B64.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "Cannot bind sign-in callback")?;
    let host = listener
        .local_addr()
        .map_err(|_| "Missing callback address")?
        .to_string();
    let redirect = format!("http://{host}/auth/callback");
    let saved_id = current["client_id"].as_str();
    let host_id = session.host_id()?;
    let mut authorize =
        Url::parse(&format!("{ISSUER}/api/accounts/authorize")).map_err(|_| "Invalid issuer")?;
    authorize.query_pairs_mut().extend_pairs([
        ("client_id", saved_id.unwrap_or("dynamic_agent_client")),
        ("response_type", "code"),
        ("redirect_uri", &redirect),
        ("scope", SCOPE),
        ("resource", API),
        ("state", &state),
        ("nonce", &nonce),
        ("ext_agent_host_id", &host_id),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
    ]);
    if saved_id.is_none() {
        authorize
            .query_pairs_mut()
            .append_pair("agent_name_hint", "Sky");
    }
    eprintln!("Continue with ChatGPT in your browser.");
    open_browser(&authorize)?;
    let fields = timeout(Duration::from_secs(180), async {
        loop {
            let (mut socket, _) = listener
                .accept()
                .await
                .map_err(|_| "Callback listener failed")?;
            if let Ok(Some(fields)) =
                timeout(Duration::from_secs(3), callback(&mut socket, &host, &state)).await
            {
                return Ok::<_, &str>(fields);
            }
        }
    })
    .await
    .map_err(|_| "ChatGPT sign-in timed out")??;
    if fields.contains_key("error") {
        return Err("ChatGPT sign-in was declined".into());
    }
    let id = fields
        .get("client_id")
        .map(String::as_str)
        .or(saved_id)
        .ok_or("Missing client registration")?;
    let suffix = id
        .strip_prefix("oaiapp_")
        .ok_or("Invalid client registration")?;
    if suffix.is_empty()
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        || saved_id.is_some_and(|old| old != id)
    {
        return Err("Unexpected client registration".into());
    }
    let http = client()?;
    let token = document(
        http.post(TOKEN).form(&[
            ("grant_type", "authorization_code"),
            ("client_id", id),
            (
                "code",
                fields
                    .get("code")
                    .ok_or("Missing authorization code")?
                    .as_str(),
            ),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", API),
        ]),
    )
    .await?;
    let jwks = document(http.get(format!("{ISSUER}/.well-known/jwks.json"))).await?;
    let jwt = string(&token, "id_token")?;
    let subject = identity(jwt, &jwks, id, &nonce)?;
    if current["subject"].as_str().is_some_and(|s| s != subject) {
        return Err("Choose the original account".into());
    }
    let mut creds = checked_tokens(&token, true)?;
    creds["client_id"] = json!(id);
    creds["id_token"] = json!(jwt);
    creds["subject"] = json!(subject);
    session.save(&creds)
}

pub async fn access_token(base: &Path) -> Result<String, String> {
    let session = Session::open(base)?;
    let mut creds = session.load()?;
    if creds["expires_at"].as_u64().unwrap_or(0) > now()? + 90 {
        return Ok(string(&creds, "access_token")?.into());
    }
    let refresh = string(&creds, "refresh_token").map_err(|_| "Run chatgpt-login first")?;
    let data = document(client()?.post(TOKEN).form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", string(&creds, "client_id")?),
        ("resource", API),
    ]))
    .await?;
    let changes = checked_tokens(&data, false)?;
    for (k, v) in changes.as_object().ok_or("Invalid token response")? {
        creds[k] = v.clone();
    }
    session.save(&creds)?;
    Ok(string(&creds, "access_token")?.into())
}

pub async fn models(base: &Path) -> Result<Vec<String>, String> {
    let token = access_token(base).await?;
    let doc = document(client()?.get(format!("{API}/models")).bearer_auth(token)).await?;
    let rows = doc["models"]
        .as_array()
        .ok_or("Invalid ChatGPT model catalog")?;
    Ok(rows
        .iter()
        .filter(|r| r["visibility"] == "list")
        .filter_map(|r| r["slug"].as_str())
        .map(str::to_owned)
        .collect())
}

pub fn select_model(catalog: &[String], requested: Option<&str>) -> Result<String, String> {
    let available = |name: &str| catalog.iter().any(|m| m == name);
    if let Some(name) = requested {
        return available(name)
            .then(|| name.to_owned())
            .ok_or_else(|| format!("Model {name} is not listed for this account"));
    }
    ["gpt-6.1-terra", "gpt-6.1-sol", "gpt-6.2-sol"]
        .into_iter()
        .find(|name| available(name))
        .map(str::to_owned)
        .ok_or_else(|| {
            "No preferred ChatGPT model is listed. Choose one from chatgpt-models with --model"
                .into()
        })
}

pub async fn check_model(base: &Path, model: &str) -> Result<(), String> {
    select_model(&models(base).await?, Some(model)).map(|_| ())
}

pub async fn logout(base: &Path) -> Result<bool, String> {
    let session = Session::open(base)?;
    let creds = session.load()?;
    let Some(token) = creds["refresh_token"].as_str() else {
        return Ok(true);
    };
    let id = string(&creds, "client_id")?;
    let confirmed = async {
        let http = client()?;
        let discovery =
            document(http.get(format!("{ISSUER}/.well-known/openid-configuration"))).await?;
        let url = Url::parse(string(&discovery, "revocation_endpoint")?)
            .map_err(|_| "Invalid revocation endpoint")?;
        if url.origin().ascii_serialization() != ISSUER
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Unexpected revocation issuer".into());
        }
        document(http.post(url).form(&[
            ("token", token),
            ("client_id", id),
            ("token_type_hint", "refresh_token"),
        ]))
        .await
    }
    .await
    .is_ok();
    session.save(&json!({"client_id":id,"subject":creds["subject"]}))?;
    Ok(confirmed)
}
