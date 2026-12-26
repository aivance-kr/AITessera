//! 공개 소개 페이지와 크롤러용 파일 (PHP `LandingController` · `SeoController`).
//!
//! 본문은 `APP_BASE_URL` 에만 의존하므로 부팅 시 한 번 만들어 두고 요청마다 바이트를 복제해 보낸다.
//! 운영 `.env` 의 `APP_BASE_URL` 은 회원 사이트(`…/app/`)를 가리키므로, 절대 URL 은 그 **오리진**으로 만든다.

use axum::body::Bytes;

use crate::demo;

const APP_HTML: &str = include_str!("../static/app.html");
const LANDING_TEMPLATE: &str = include_str!("../static/landing.html");
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 크롤링을 허용할 AI 크롤러 User-Agent (PHP SeoController::AI_CRAWLERS)
const AI_CRAWLERS: [&str; 7] = [
    "GPTBot",
    "ChatGPT-User",
    "OAI-SearchBot",
    "ClaudeBot",
    "Claude-User",
    "PerplexityBot",
    "Google-Extended",
];

pub struct SitePages {
    pub landing: Bytes,
    pub robots: Bytes,
    pub sitemap: Bytes,
    pub llms: Bytes,
    /// 회원 사이트(SPA) HTML
    pub app: Bytes,
}

impl SitePages {
    pub fn new(app_base_url: &str, demo_mode: bool) -> Self {
        let base = origin(app_base_url);
        let (landing, app) = if demo_mode {
            (
                Bytes::from(demo::landing(&landing(&base))),
                Bytes::from(demo::app(APP_HTML)),
            )
        } else {
            (
                Bytes::from(landing(&base)),
                Bytes::from_static(APP_HTML.as_bytes()),
            )
        };
        Self {
            landing,
            app,
            robots: Bytes::from(robots(&base)),
            sitemap: Bytes::from(sitemap(&base)),
            llms: Bytes::from(llms(&base)),
        }
    }
}

/// `https://host[:port]/path…` → `https://host[:port]` (경로·끝 슬래시 제거)
fn origin(url: &str) -> String {
    let url = url.trim();
    match url.find("://") {
        Some(idx) => {
            let rest = &url[idx + 3..];
            let host_end = rest.find('/').unwrap_or(rest.len());
            format!("{}{}", &url[..idx + 3], &rest[..host_end])
        }
        None => url.trim_end_matches('/').to_string(),
    }
}

/// PHP `htmlspecialchars(…, ENT_QUOTES)` — HTML 속성·XML 텍스트 양쪽에 안전하다
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(c),
        }
    }
    out
}

fn landing(base: &str) -> String {
    LANDING_TEMPLATE
        .replace("{{version}}", &escape(APP_VERSION))
        .replace("{{base_url}}", &escape(base))
}

fn robots(base: &str) -> String {
    let rules = "Allow: /\nDisallow: /api/\nDisallow: /app/\n";
    let mut body = format!("User-agent: *\n{rules}");
    for agent in AI_CRAWLERS {
        body.push_str(&format!("\nUser-agent: {agent}\n{rules}"));
    }
    body.push_str(&format!("\nSitemap: {base}/sitemap.xml\n"));
    body
}

fn sitemap(base: &str) -> String {
    let loc = escape(&format!("{base}/"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n  \
         <url>\n    <loc>{loc}</loc>\n    <changefreq>monthly</changefreq>\n    <priority>1.0</priority>\n  </url>\n\
         </urlset>\n"
    )
}

fn llms(base: &str) -> String {
    format!(
        "# AITessera\n\n\
         > AITessera 는 AIvance 제품군을 위한 JWT 기반 인증·인가 REST API 입니다. 가입, 이메일 인증, 로그인, 토큰 갱신, 로그아웃, 회원 관리를 하나의 API 로 제공합니다. API 서버는 Rust(Axum + SQLx)로 구현되어 있습니다.\n\n\
         - 토큰: Access 토큰 15분, Refresh 토큰 14일(회전·폐기 지원). 서명 알고리즘은 HS256 또는 RS256 으로 고정합니다.\n\
         - 역할: 운영자, 대행사, 일반회원 (JWT role 클레임 기반 접근 제어).\n\
         - 공개키: RS256 사용 시 JWKS(RFC 7517)로 공개키를 제공합니다.\n\
         - 보호된 API 는 Authorization: Bearer 토큰이 필요합니다.\n\n\
         ## Docs\n\n\
         - [소개 페이지]({base}/): 기능, 아키텍처, 적용 기술, 성능 비교, FAQ\n\
         - [테스트 웹]({base}/app/): 로그인·회원가입·내 정보·운영자 회원 관리 데모\n\
         - [API 문서 (Swagger)]({base}/api/docs): 요청·응답 스키마\n\
         - [OpenAPI 스펙]({base}/api/v1/openapi.json): 기계 판독용 API 명세\n\
         - [JWKS]({base}/.well-known/jwks.json): 토큰 검증용 공개키 세트\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 기준_url_은_오리진만_쓴다() {
        assert_eq!(
            origin("https://tessera.aivance.kr/app/"),
            "https://tessera.aivance.kr"
        );
        assert_eq!(origin("http://localhost:8305/"), "http://localhost:8305");
        assert_eq!(
            origin("https://tessera.aivance.kr"),
            "https://tessera.aivance.kr"
        );
    }

    #[test]
    fn 소개_페이지에_자리표시자가_남지_않는다() {
        let pages = SitePages::new("https://tessera.aivance.kr/app/", false);
        let html = std::str::from_utf8(&pages.landing).unwrap();
        assert!(!html.contains("{{"));
        assert!(html.contains(r#"<link rel="canonical" href="https://tessera.aivance.kr/">"#));
        assert!(html.contains(r#"href="/app/login?demo=1""#));
        // 데모 모드가 꺼져 있으면 회원 사이트는 원본 그대로다
        assert_eq!(&pages.app[..], APP_HTML.as_bytes());
    }

    #[test]
    fn 데모_모드에서만_화면이_바뀐다() {
        let pages = SitePages::new("https://tessera.aivance.kr/app/", true);
        let landing = std::str::from_utf8(&pages.landing).unwrap();
        let app = std::str::from_utf8(&pages.app).unwrap();
        assert!(!landing.contains("{{"));
        assert!(!landing.contains("demo=1"));
        assert!(app.contains("데모 사이트입니다."));
    }

    #[test]
    fn 크롤러_파일은_오리진_기준_절대_url_을_쓴다() {
        let pages = SitePages::new("https://tessera.aivance.kr/app/", false);
        let robots = std::str::from_utf8(&pages.robots).unwrap();
        assert!(robots.ends_with("Sitemap: https://tessera.aivance.kr/sitemap.xml\n"));
        assert!(robots.contains("User-agent: ClaudeBot\nAllow: /\nDisallow: /api/\n"));
        let sitemap = std::str::from_utf8(&pages.sitemap).unwrap();
        assert!(sitemap.contains("<loc>https://tessera.aivance.kr/</loc>"));
    }

    #[test]
    fn html_특수문자를_이스케이프한다() {
        assert_eq!(escape(r#"a&b<"'>"#), "a&amp;b&lt;&quot;&#039;&gt;");
    }
}
