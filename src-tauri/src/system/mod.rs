pub mod dbus;
pub mod instance;
pub mod secrets;
pub mod updater;

use std::sync::OnceLock;
use std::time::Duration;

const HTTP_USER_AGENT: &str = concat!(
    "GNUSync/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/avaloslucas/GNUSync)"
);

/// Cliente HTTP único compartido en todo el proceso (reutiliza pool TLS/rustls y root certs).
/// Cada llamador puede ajustar su timeout individual mediante `RequestBuilder::timeout(...)`.
pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(HTTP_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Cliente HTTP dedicado a descargas de actualizaciones con política de redirects estricta:
/// solo permite saltos HTTPS hacia dominios oficiales de GitHub Releases.
pub fn shared_updater_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 8 {
                return attempt.error("Demasiadas redirecciones al descargar la actualización");
            }
            let url = attempt.url();
            let is_https = url.scheme().eq_ignore_ascii_case("https");
            let host = url.host_str().unwrap_or("").to_ascii_lowercase();
            let trusted_host = matches!(
                host.as_str(),
                "github.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            );
            if is_https && trusted_host {
                attempt.follow()
            } else {
                let blocked_url = url.as_str().to_string();
                attempt.error(format!(
                    "Redirección bloqueada hacia destino no confiable: {blocked_url}"
                ))
            }
        });

        reqwest::Client::builder()
            .user_agent(HTTP_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .redirect(policy)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}
