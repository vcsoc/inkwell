//! Stateless unsubscribe browser. URLs, page text and form values are private;
//! only constant progress messages and errors may reach the activity log.
use dom_query::Document;
use reqwest::{Url, blocking::Client, header, redirect, retry};
use std::{
    io::Read,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const MAX_BYTES: usize = 512 * 1024;
const MAX_URL: usize = 8192;
const MAX_ACTIONS: usize = 16;
const BLOCKED: &str = "Blocked an unsafe or unrelated destination.";

pub struct Page {
    pub url: String,
    pub text: String,
    pub actions: Vec<Action>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Action {
    pub label: String,
    pub url: String,
    pub post: Option<Vec<(String, String)>>,
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                | [224..=255, ..]
        ),
        IpAddr::V6(ip) => {
            // Only global unicast; exclude protocol assignments, documentation,
            // 6to4 and other address-embedding ranges (including mapped IPv4).
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

fn pinned(addrs: impl IntoIterator<Item = SocketAddr>) -> Result<SocketAddr, String> {
    let mut first = None;
    for addr in addrs {
        if !public(addr.ip()) || addr.port() != 443 {
            return Err(BLOCKED.into());
        }
        first.get_or_insert(addr);
    }
    first.ok_or_else(|| "No public address found.".into())
}

fn sensitive(s: &str) -> bool {
    let key: String = s
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    [
        "login",
        "signin",
        "password",
        "passwd",
        "credential",
        "checkout",
        "payment",
        "billing",
        "creditcard",
        "purchase",
        "oauth",
        "authenticat",
        "staysubscribed",
        "keepme",
        "buynow",
        "cancelunsubscribe",
        "undounsubscribe",
        "addtocart",
        "paynow",
        "signup",
        "registeraccount",
        "donate",
        "deleteaccount",
        "closeaccount",
        "resubscribe",
        "keepsubscribed",
        "donotunsubscribe",
        "dontunsubscribe",
    ]
    .iter()
    .any(|term| key.contains(term))
}

fn target(raw: &str, base: Option<&Url>) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > MAX_URL
        || raw.starts_with('#')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
    {
        return None;
    }
    let mut url = Url::options().base_url(base).parse(raw).ok()?;
    url.set_fragment(None);
    let host = url.host_str()?.trim_matches(['[', ']']);
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > MAX_URL
        || base.is_some_and(|b| b.origin() != url.origin())
        || sensitive(host)
        || sensitive(url.path())
        || url.path().contains('%')
        || url
            .query_pairs()
            .any(|(k, v)| sensitive(&k) || sensitive(&v))
    {
        return None;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) if !public(ip) => return None,
        Err(_)
            if !host.contains('.')
                || host.ends_with('.')
                || host.ends_with(".localhost")
                || host.ends_with(".local") =>
        {
            return None;
        }
        _ => (),
    }
    Some(url)
}

fn unsubscribe(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w, "unsubscribe" | "unsub" | "optout" | "unsubscribeall"))
        || [
            "opt out",
            "opt-out",
            "stop receiving emails",
            "stop emails",
            "remove me from",
        ]
        .iter()
        .any(|x| lower.contains(x))
}

fn label(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

fn document(html: &str) -> Option<Document> {
    if html.len() > MAX_BYTES || html.bytes().filter(|b| *b == b'<').count() > 12000 {
        return None;
    }
    let doc = Document::from(html);
    doc.select("script, style, template, iframe, object, svg, img")
        .remove();
    Some(doc)
}

fn anchors(doc: &Document, base: Option<&Url>) -> Vec<Action> {
    let mut actions = Vec::new();
    for a in doc.select("a[href]").iter().take(512) {
        if a.is("[hidden], [aria-hidden=true], [hidden] a, [aria-hidden=true] a, [download]") {
            continue;
        }
        let Some(url) = target(&a.attr_or("href", ""), base) else {
            continue;
        };
        let text = a.text();
        let title = if text.trim().is_empty() {
            label(&a.attr_or("aria-label", ""))
        } else {
            label(&text)
        };
        let generic = matches!(
            title.to_ascii_lowercase().as_str(),
            "" | "here" | "click here" | "confirm"
        );
        if sensitive(&title)
            || !(unsubscribe(&title) || generic && unsubscribe(url.path()))
            || actions.iter().any(|a: &Action| a.url == url.as_str())
        {
            continue;
        }
        actions.push(Action {
            label: if generic { "Unsubscribe".into() } else { title },
            url: url.into(),
            post: None,
        });
        if actions.len() == MAX_ACTIONS {
            break;
        }
    }
    actions
}

/// Extract candidates offline. DNS is checked only at the point of navigation.
pub fn links(html: &str) -> Vec<Action> {
    document(html).map_or_else(Vec::new, |doc| anchors(&doc, None))
}

fn safe_fields(fields: &[(String, String)]) -> bool {
    fields.len() <= 24
        && fields.iter().all(|(name, value)| {
            let key = name.to_ascii_lowercase();
            value.len() <= 2048
                && !sensitive(value)
                && match key.as_str() {
                    "list-unsubscribe" => value.eq_ignore_ascii_case("one-click"),
                    "action" | "submit" | "intent" => {
                        unsubscribe(value) || value.eq_ignore_ascii_case("confirm")
                    }
                    "unsubscribe" | "optout" => matches!(
                        value.to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on" | "unsubscribe"
                    ),
                    "id"
                    | "uid"
                    | "list"
                    | "list_id"
                    | "subscriber_id"
                    | "token"
                    | "csrf"
                    | "_csrf"
                    | "csrf_token"
                    | "_token"
                    | "csrfmiddlewaretoken"
                    | "signature"
                    | "hash"
                    | "key"
                    | "u"
                    | "e" => true,
                    _ => false,
                }
        })
}

fn forms(doc: &Document, base: &Url, actions: &mut Vec<Action>) {
    // Do not guess at external controls, alternate submitters or user input.
    if doc.select("[form]").exists() {
        return;
    }
    'forms: for form in doc.select("form").iter().take(32) {
        if actions.len() >= MAX_ACTIONS {
            break;
        }
        let method = form.attr_or("method", "get").to_ascii_lowercase();
        let unsupported =
            "select, textarea, fieldset, [disabled], [formaction], [formmethod], [formenctype]";
        if form.is("[hidden], [aria-hidden=true], [hidden] form, [aria-hidden=true] form")
            || ["id", "name", "class"]
                .iter()
                .any(|attr| sensitive(&form.attr_or(attr, "")))
            || !matches!(method.as_str(), "get" | "post")
            || sensitive(&form.text())
            || !form
                .attr_or("enctype", "application/x-www-form-urlencoded")
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            || form.select(unsupported).exists()
        {
            continue;
        }
        let dest = form.attr_or("action", "");
        let Some(mut url) = target(
            if dest.trim().is_empty() {
                base.as_str()
            } else {
                &dest
            },
            Some(base),
        ) else {
            continue;
        };
        let mut fields = Vec::new();
        let mut submit = None;
        for input in form.select("input, button").iter() {
            let button = input.is("button");
            let kind = input.attr_or("type", if button { "submit" } else { "text" });
            let value = input.attr_or("value", "").to_string();
            if kind.eq_ignore_ascii_case("submit") && submit.is_none() {
                let title = if button {
                    label(&input.text())
                } else {
                    label(&value)
                };
                if input
                    .is("[hidden], [aria-hidden=true], [hidden] button, [aria-hidden=true] button")
                    || sensitive(&title)
                    || !(unsubscribe(&title)
                        || title.eq_ignore_ascii_case("confirm") && unsubscribe(url.path()))
                {
                    continue 'forms;
                }
                submit = Some(title);
            } else if button || !kind.eq_ignore_ascii_case("hidden") {
                continue 'forms;
            }
            if let Some(name) = input.attr("name") {
                fields.push((name.to_string(), value));
            }
        }
        let Some(label) = submit else { continue };
        if !safe_fields(&fields) {
            continue;
        }
        let post = if method == "post" {
            Some(fields)
        } else {
            if !fields.is_empty() {
                url.set_query(None);
                url.query_pairs_mut().extend_pairs(&fields);
            }
            if url.as_str().len() > MAX_URL {
                continue;
            }
            None
        };
        actions.push(Action {
            label,
            url: url.into(),
            post,
        });
    }
}

fn page(url: Url, html: &str) -> Result<Page, String> {
    let doc = document(html).ok_or("Page too large or complex.")?;
    // A <base> would change where relative actions go. Do not guess.
    let mut actions = Vec::new();
    if !doc.select("base[href]").exists() {
        actions = anchors(&doc, Some(&url));
        forms(&doc, &url, &mut actions);
    }
    doc.select("[hidden], [aria-hidden=true]").remove();
    let text = doc.select("body").text().chars().take(16000).collect();
    Ok(Page {
        url: url.into(),
        text,
        actions,
    })
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Cancelled.".into())
    } else {
        Ok(())
    }
}

pub fn visit(
    url: &str,
    post: Option<&[(String, String)]>,
    cancel: &AtomicBool,
    mut log: impl FnMut(String),
) -> Result<Page, String> {
    check(cancel)?;
    let url = target(url, None).ok_or(BLOCKED)?;
    if post.is_some_and(|fields| !safe_fields(fields)) {
        return Err(BLOCKED.into());
    }
    log("Checking public HTTPS destination.".into());
    check(cancel)?;
    let host = url.host_str().ok_or(BLOCKED)?.trim_matches(['[', ']']);
    let addr = pinned(
        (host, 443)
            .to_socket_addrs()
            .map_err(|_| "Address lookup failed.")?,
    )?;
    check(cancel)?;
    // All redirects remain on this origin, so the same validated address and
    // TLS server name apply throughout. No shared sessions or ambient proxy.
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .resolve(host, addr)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| "Browser unavailable.")?;
    navigate(&client, url, post, cancel, log, |request| {
        request.send().map_err(|_| "HTTPS request failed.".into())
    })
}

fn navigate(
    client: &Client,
    mut url: Url,
    mut post: Option<&[(String, String)]>,
    cancel: &AtomicBool,
    mut log: impl FnMut(String),
    mut send: impl FnMut(
        reqwest::blocking::RequestBuilder,
    ) -> Result<reqwest::blocking::Response, String>,
) -> Result<Page, String> {
    for _ in 0..=4 {
        check(cancel)?;
        log(if post.is_some() {
            "Submitting unsubscribe form."
        } else {
            "Opening HTTPS page."
        }
        .into());
        check(cancel)?;
        let request = match post {
            Some(fields) => client.post(url.clone()).form(fields),
            None => client.get(url.clone()),
        };
        let response = send(request.header(header::ACCEPT, "text/html, text/plain"))?;
        check(cancel)?;
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            // Never replay form data to a different endpoint.
            if post.is_some() && matches!(status.as_u16(), 307 | 308) {
                return Err(BLOCKED.into());
            }
            post = None;
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(BLOCKED)?;
            url = target(location, Some(&url)).ok_or(BLOCKED)?;
            continue;
        }
        if !status.is_success() {
            return Err(format!("HTTPS request returned {}.", status.as_u16()));
        }
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(mime.as_str(), "text/html" | "text/plain") {
            return Err("Expected a text page.".into());
        }
        let mut bytes = Vec::new();
        let mut reader = response.take((MAX_BYTES + 1) as u64);
        let mut buf = [0; 8192];
        loop {
            check(cancel)?;
            let n = reader.read(&mut buf).map_err(|_| "Could not read page.")?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        check(cancel)?;
        if bytes.len() > MAX_BYTES {
            return Err("Page too large.".into());
        }
        let text = String::from_utf8_lossy(&bytes);
        log("Searching page for unsubscribe controls.".into());
        check(cancel)?;
        let result = if mime == "text/plain" {
            Page {
                url: url.into(),
                text: text.chars().take(16000).collect(),
                actions: Vec::new(),
            }
        } else {
            page(url, &text)?
        };
        check(cancel)?;
        return Ok(result);
    }
    Err("Too many redirects.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://news.example/unsubscribe?t=private").unwrap()
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn offline_unsubscribe_journey() {
        use tauri::http::Response;
        let cancel = AtomicBool::new(false);
        let client = Client::builder().no_proxy().build().unwrap();
        let start =
            links(r#"<a href="https://news.example/unsubscribe?t=private">Unsubscribe</a>"#)
                .remove(0);
        let mut logs = Vec::new();
        let mut log = |line| logs.push(line);
        let landing = navigate(&client, target(&start.url, None).unwrap(), None, &cancel, &mut log, |req| {
            let req = req.build().unwrap();
            assert_eq!(req.url(), &base());
            assert_eq!(req.method(), reqwest::Method::GET);
            Ok(Response::builder().header(header::CONTENT_TYPE,"text/html; charset=UTF-8")
                .header(header::SET_COOKIE,"session=private")
                .body(r#"<img src="/track"><script>fetch('/track')</script>
                <form method=post action=/confirm><input type=hidden name=token value="secret value"><button>Unsubscribe</button></form>"#).unwrap().into())
        }).unwrap();
        assert_eq!(landing.actions.len(), 1);
        let form = &landing.actions[0];
        let mut count = 0;
        let done = navigate(
            &client,
            target(&form.url, Some(&base())).unwrap(),
            form.post.as_deref(),
            &cancel,
            &mut log,
            |req| {
                count += 1;
                let req = req.build().unwrap();
                assert!(!req.headers().contains_key(header::COOKIE));
                assert!(!req.headers().contains_key(header::AUTHORIZATION));
                if count == 1 {
                    assert_eq!(req.method(), reqwest::Method::POST);
                    assert_eq!(req.url().path(), "/confirm");
                    assert_eq!(
                        req.body().unwrap().as_bytes().unwrap(),
                        b"token=secret+value"
                    );
                    Ok(Response::builder()
                        .status(303)
                        .header(header::LOCATION, "/done")
                        .body("")
                        .unwrap()
                        .into())
                } else {
                    assert_eq!(req.method(), reqwest::Method::GET);
                    assert!(req.body().is_none());
                    Ok(Response::builder()
                        .header(header::CONTENT_TYPE, "text/plain")
                        .body("You have been unsubscribed.")
                        .unwrap()
                        .into())
                }
            },
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(done.url, "https://news.example/done");
        assert_eq!(done.text, "You have been unsubscribed.");
        assert!(done.actions.is_empty());
        assert!(logs.iter().all(|line| !line.contains("private")
            && !line.contains("secret")
            && !line.contains('?')));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn unsafe_http_responses_stop_before_another_request() {
        use tauri::http::Response;
        let client = Client::builder().no_proxy().build().unwrap();
        for (status, location, mime, body) in [
            (302, "//other.example", "text/html", String::new()),
            (307, "/another", "text/html", String::new()),
            (200, "", "image/png", String::new()),
            (200, "", "text/html", "a".repeat(MAX_BYTES + 1)),
        ] {
            let mut count = 0;
            let result = navigate(
                &client,
                base(),
                Some(&[]),
                &AtomicBool::new(false),
                |_| {},
                |_| {
                    count += 1;
                    Ok(Response::builder()
                        .status(status)
                        .header(header::LOCATION, location)
                        .header(header::CONTENT_TYPE, mime)
                        .body(body.clone())
                        .unwrap()
                        .into())
                },
            );
            assert!(result.is_err());
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn only_recognized_unsubscribe_fields_are_permitted() {
        assert!(safe_fields(&[(
            "List-Unsubscribe".into(),
            "One-Click".into()
        )]));
        assert!(!safe_fields(&[(
            "List-Unsubscribe".into(),
            "Subscribe".into()
        )]));
        assert!(!safe_fields(&[("action".into(), "login".into())]));
    }

    #[test]
    fn pins_only_wholly_public_answers() {
        let good = SocketAddr::from(([93, 184, 216, 34], 443));
        assert_eq!(pinned([good]).unwrap(), good);
        assert!(pinned([]).is_err());
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
        for host in [
            "127.0.0.1",
            "10.0.0.1",
            "0.0.0.0",
            "100.64.1.2",
            "169.254.169.254",
            "172.17.0.1",
            "192.168.1.2",
            "224.1.1.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "2002:7f00:1::",
            "2001:db8::1",
            "fc00::1",
            "fe80::1",
            "64:ff9b::a00:1",
        ] {
            assert!(
                pinned([good, SocketAddr::new(host.parse().unwrap(), 443)]).is_err(),
                "{host}"
            );
        }
    }

    #[test]
    fn destinations_and_redirects_fail_closed() {
        for raw in [
            "javascript:void(0)",
            "http://news.example",
            "https://news.example:8443",
            "https://a:b@news.example",
            "https://127.1",
            "https://2130706433",
            "https://[::1]",
            "https://news.example/sign-in",
            "https://news.example/%6cogin",
        ] {
            assert!(target(raw, None).is_none(), "{raw}");
        }
        for raw in [
            "//other.example",
            "https://news.example.evil.test",
            "/checkout",
            "/?action=delete_account",
        ] {
            assert!(target(raw, Some(&base())).is_none());
        }
        assert_eq!(
            target("/confirm#secret", Some(&base())).unwrap().as_str(),
            "https://news.example/confirm"
        );
    }

    #[test]
    fn cached_messages_only_offer_safe_absolute_unsubscribe_links() {
        let actions = links(
            r#"<a href="/unsubscribe">unsubscribe</a>
            <a href="https://news.example/shop">Buy now</a>
            <a href="https://news.example/unsubscribe">Don't unsubscribe</a>
            <a hidden href="https://news.example/optout">opt out</a>
            <a href="https://news.example/t?a=1&amp;b=2"><b>Unsubscribe</b></a>"#,
        );
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].url, "https://news.example/t?a=1&b=2");
        assert!(links(&"x".repeat(MAX_BYTES + 1)).is_empty());
    }

    #[test]
    fn text_only_browser_finds_same_origin_links_and_forms() {
        let p = page(base(),r#"<script>secret</script><img src="/track"><div hidden>secret</div>
            <a href="//other.example/optout">Opt out</a><a href="/unsub">Unsubscribe</a>
            <form action="/submit" method="POST"><input type=hidden name=token value="a&amp;b"><button>Unsubscribe</button></form>
            <form action="/unsubscribe"><input type=hidden name=id value="a b"><input type=submit value=Confirm></form>"#).unwrap();
        assert!(!p.text.contains("secret"));
        assert_eq!(p.actions.len(), 3);
        assert_eq!(p.actions[0].url, "https://news.example/unsub");
        assert_eq!(
            p.actions[1].post.as_ref().unwrap(),
            &[("token".to_string(), "a&b".to_string())]
        );
        assert_eq!(p.actions[2].url, "https://news.example/unsubscribe?id=a+b");
    }

    #[test]
    fn reject_ambiguous_sensitive_or_foreign_forms() {
        for controls in [
            "<input type=password hidden>",
            "<input type=email>",
            "<input type=hidden name=card_number>",
            "<input type=hidden name=action value=buy>",
            "<textarea></textarea>",
            "<button>Subscribe</button>",
            "<input type=checkbox>",
        ] {
            assert!(
                page(
                    base(),
                    &format!("<form>{controls}<button>Unsubscribe</button></form>")
                )
                .unwrap()
                .actions
                .is_empty(),
                "{controls}"
            );
        }
        for attrs in [
            "action='//other.example'",
            "action='/login'",
            "class='payment'",
            "method='dialog'",
        ] {
            assert!(
                page(
                    base(),
                    &format!("<form {attrs}><button>Unsubscribe</button></form>")
                )
                .unwrap()
                .actions
                .is_empty()
            );
        }
        assert!(
            page(
                base(),
                "<form><button formaction='/billing'>Unsubscribe</button></form>"
            )
            .unwrap()
            .actions
            .is_empty()
        );
    }

    #[test]
    fn cancellation_and_errors_do_not_leak_urls_or_submit_requests() {
        let cancelled = AtomicBool::new(false);
        let result = visit(base().as_str(), None, &cancelled, |line| {
            assert!(!line.contains("private") && !line.contains("news.example"));
            cancelled.store(true, Ordering::Release);
        });
        assert_eq!(result.err().unwrap(), "Cancelled.");
        assert!(visit(base().as_str(), None, &cancelled, |_| panic!()).is_err());
        assert_eq!(
            visit(
                base().as_str(),
                Some(&[("password".into(), "secret".into())]),
                &AtomicBool::new(false),
                |_| panic!()
            )
            .err()
            .unwrap(),
            BLOCKED
        );
    }
}
