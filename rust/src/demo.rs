//! 데모 모드(`DEMO_MODE=true`) 전용 동작 — 닫힌 테스트 사이트를 컨테이너로 잠깐 열 때만 쓴다.
//!
//! 꺼져 있으면(기본값) 이 모듈의 라우트·헤더·문구는 하나도 쓰이지 않는다.

use std::net::IpAddr;

use axum::http::HeaderMap;

/// 데모 프록시가 실제 방문자 IP 를 넣는 헤더. 프록시가 항상 덮어쓰므로 방문자가 보낸 값은 남지 않는다.
const CLIENT_IP_HEADER: &str = "x-demo-client-ip";

/// DB 까지 읽는 준비 확인 주소. `/health` 는 고정 응답이라 DB 가 죽어 있어도 200 이다.
pub const READY_PATH: &str = "/health/db";

/// 막은 기능을 호출했을 때의 안내
pub const BLOCKED_MESSAGE: &str = "데모 사이트에서는 사용할 수 없는 기능입니다.";

pub struct Asset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub body: &'static [u8],
}

macro_rules! asset {
    ($name:literal, $content_type:literal) => {
        Asset {
            path: concat!("/", $name),
            content_type: $content_type,
            body: include_bytes!(concat!("../../public/", $name)),
        }
    };
}

/// 운영에서는 웹서버가 `public/` 에서 직접 주는 파일. 데모에서는 모든 경로가 이 서버로 온다.
pub const ASSETS: [Asset; 6] = [
    asset!("favicon.ico", "image/x-icon"),
    asset!("favicon.svg", "image/svg+xml"),
    asset!("apple-touch-icon.png", "image/png"),
    asset!("icon-512.png", "image/png"),
    asset!("logo.png", "image/png"),
    asset!("logo.svg", "image/svg+xml"),
];

pub fn is_asset(path: &str) -> bool {
    ASSETS.iter().any(|a| a.path == path)
}

/// 데모 프록시가 넘긴 방문자 IP. 헤더가 없거나 IP 가 아니면 `None`.
pub fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get_all(CLIENT_IP_HEADER)
        .iter()
        .next_back()?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

const NOTICE: &str =
    "데모 사이트입니다. 입력한 내용은 데모가 끝나면 삭제되니 실제 개인정보를 넣지 마세요. \
                      회원가입과 메일 발송은 꺼져 있습니다.";

/// 화면에서 (찾을 글, 바꿀 글). 원본이 바뀌어 못 찾으면 아래 테스트가 실패한다.
const LANDING_EDITS: [(&str, &str); 2] = [
    (
        r#"<a class="btn primary" href="/app/login?demo=1">테스트 웹 바로 접속</a>"#,
        r#"<a class="btn primary" href="/app/">테스트 웹 열기</a>"#,
    ),
    (
        r#"<a class="btn primary" href="/app/login?demo=1">데모 계정으로 접속</a>
            <a class="btn" href="/app/">테스트 웹 열기</a>"#,
        r#"<a class="btn primary" href="/app/">테스트 웹 열기</a>"#,
    ),
];

const LANDING_ACCOUNT: (&str, &str) = ("          <dl>\n            <dt>아이디</dt>", "</dl>\n");
const LANDING_INTRO: &str = "로그인 · 내 정보 · 토큰 검증 · 운영자 회원 관리 화면을 실제 API 로 확인할 수 있는 데모 사이트입니다.";

const APP_EDITS: [(&str, &str); 5] = [
    (
        "[link('/login', '로그인'), link('/signup', '회원가입', 'btn sm')]",
        "[link('/login', '로그인')]",
    ),
    (
        "form = h('form', { novalidate: true }, al.box, email.wrap, pw.wrap, aff.wrap, rem.wrap, btn, demoBtn);",
        "form = h('form', { novalidate: true }, al.box, email.wrap, pw.wrap, aff.wrap, rem.wrap, btn);",
    ),
    (
        "safe(() => localStorage.getItem('aitessera.aff'), '') || 'aicura'",
        "safe(() => localStorage.getItem('aitessera.aff'), '') || 'aivance'",
    ),
    (
        "'아직 계정이 없나요? ', link('/signup', '회원가입')",
        "'전달받은 데모 계정으로만 로그인할 수 있습니다.'",
    ),
    (
        "route(/^\\/signup$/, async () => {\n",
        "route(/^\\/signup$/, async () => {\n    return h('div', { class: 'auth card' }, h('h1', { text: '회원가입' }), h('p', { class: 'sub', text: '데모 사이트에서는 회원가입을 할 수 없습니다.' }), link('/login', '로그인', 'btn'));\n",
    ),
];

/// 공개된 고정 계정으로 로그인하는 코드가 있는 줄. 데모에는 그 계정이 없다.
const APP_REMOVED_LINES: [&str; 7] = [
    "  // 데모 사이트 체험용 계정",
    "  const DEMO = {",
    "    // 데모 계정으로 채워 바로 로그인",
    "    const demoBtn = ",
    "    demoBtn.addEventListener(",
    "    // 라우터가 화면을 붙인 뒤에 제출해야 한다",
    "    if (qs.get('demo') === '1')",
];

const APP_MAIN: &str = r#"<main id="view"></main>"#;

/// 소개 페이지에서 공개 고정 계정을 지우고 데모 안내를 넣는다
pub fn landing(html: &str) -> String {
    let mut out = apply(html, &LANDING_EDITS).replacen(LANDING_INTRO, NOTICE, 1);
    if let Some(start) = out.find(LANDING_ACCOUNT.0) {
        if let Some(len) = out[start..].find(LANDING_ACCOUNT.1) {
            out.replace_range(start..start + len + LANDING_ACCOUNT.1.len(), "");
        }
    }
    out
}

/// 회원 사이트에서 고정 계정 로그인·가입 화면을 빼고 데모 안내를 넣는다
pub fn app(html: &str) -> String {
    let kept: String = html
        .split_inclusive('\n')
        .filter(|line| !APP_REMOVED_LINES.iter().any(|p| line.starts_with(p)))
        .collect();
    let notice = format!(
        r#"<div class="alert warn" role="note" style="max-width:1040px;margin:16px auto 0">{NOTICE}</div>
{APP_MAIN}"#
    );
    apply(&kept, &APP_EDITS).replacen(APP_MAIN, &notice, 1)
}

fn apply(html: &str, edits: &[(&str, &str)]) -> String {
    edits.iter().fold(html.to_string(), |acc, (from, to)| {
        acc.replacen(from, to, 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const LANDING: &str = include_str!("../static/landing.html");
    const APP: &str = include_str!("../static/app.html");

    #[test]
    fn 바꿀_글이_원본에_정확히_한_번씩_있다() {
        for (from, _) in LANDING_EDITS {
            assert_eq!(LANDING.matches(from).count(), 1, "{from}");
        }
        for from in [LANDING_INTRO, LANDING_ACCOUNT.0] {
            assert_eq!(LANDING.matches(from).count(), 1, "{from}");
        }
        for (from, _) in APP_EDITS {
            assert_eq!(APP.matches(from).count(), 1, "{from}");
        }
        assert_eq!(APP.matches(APP_MAIN).count(), 1);
        for prefix in APP_REMOVED_LINES {
            let count = APP.lines().filter(|l| l.starts_with(prefix)).count();
            assert_eq!(count, 1, "{prefix}");
        }
    }

    #[test]
    fn 데모_화면에는_고정_계정과_자동_로그인이_없다() {
        for html in [landing(LANDING), app(APP)] {
            for secret in [
                "admin@aivance.test",
                "password1234!",
                "demo=1",
                "demoBtn",
                "DEMO.",
            ] {
                assert!(!html.contains(secret), "{secret}");
            }
            assert!(html.contains(NOTICE));
        }
        assert!(!app(APP).contains("link('/signup'"));
    }

    #[test]
    fn 방문자_ip_헤더는_ip_일_때만_쓴다() {
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(&headers), None);
        headers.insert(CLIENT_IP_HEADER, HeaderValue::from_static("203.0.113.7"));
        assert_eq!(client_ip(&headers), Some("203.0.113.7".parse().unwrap()));
        headers.insert(CLIENT_IP_HEADER, HeaderValue::from_static("2001:db8::1"));
        assert_eq!(client_ip(&headers), Some("2001:db8::1".parse().unwrap()));
        headers.insert(CLIENT_IP_HEADER, HeaderValue::from_static("unknown"));
        assert_eq!(client_ip(&headers), None);
    }
}
