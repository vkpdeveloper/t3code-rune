//! Reads what a linked page calls itself, and its icon. Runs away from the window.
//!
//! Nobody asked for these requests, so they only go to public addresses, and a page's words are
//! never trusted to be more than plain text.

use std::net::IpAddr;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rune::image::{ImageLimits, SvgRasterOptions, encode_png_rgba8};
use rune_kit::markdown::{Block, parse};
use serde::{Deserialize, Serialize};
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, ResponseExt};
use url::{Host, Url};

const TIMEOUT: Duration = Duration::from_secs(10);
const REDIRECTS: u32 = 5;
/// Enough for the head of any page. What comes after it is not read.
const LIMIT: u64 = 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (compatible; LinkPreview/1.0)";
/// Twice the size it is drawn at, for a dense display.
const ICON_SIDE: u32 = 32;
const TITLE_LENGTH: usize = 200;

/// What a page said about itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Page {
    pub title: Option<String>,
    /// A small PNG, in base64.
    pub icon: Option<String>,
}

impl Page {
    pub fn icon(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.icon.as_ref()?).ok()
    }
}

/// None when nothing answered, so it is worth asking again another day.
pub(crate) fn read(address: &str) -> Option<Page> {
    let address = Url::parse(address).ok()?;
    let agent = agent(PublicOnly::default());
    let answer = get(&agent, &address, "text/html,application/xhtml+xml")?;
    let head =
        if answer.is_page { head(&String::from_utf8_lossy(&answer.body)) } else { Head::default() };
    let has_mark = address.host_str().and_then(t3_markdown::code_host).is_some();
    let icon = if has_mark { None } else { icon(&agent, &answer.address, head.icon.as_deref()) };
    Some(Page { title: head.title, icon })
}

fn agent(resolver: impl Resolver) -> Agent {
    let config = Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .max_redirects(REDIRECTS)
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        // A proxy would look the name up itself, past the check for public addresses.
        .proxy(None)
        .build();
    Agent::with_parts(config, DefaultConnector::default(), resolver)
}

struct Answer {
    /// Where the redirects ended.
    address: Url,
    is_page: bool,
    /// Empty for an error, whose page would only name the error.
    body: Vec<u8>,
}

fn get(agent: &Agent, address: &Url, accept: &str) -> Option<Answer> {
    let response = agent.get(address.as_str()).header("Accept", accept).call().ok()?;
    let address = Url::parse(&response.get_uri().to_string()).ok()?;
    let is_page = response.body().mime_type().is_some_and(|kind| kind.contains("html"));
    let mut body = Vec::new();
    if response.status().is_success() {
        let reader = response.into_body().into_reader();
        // What arrived before the connection broke may well hold the title.
        let _ = std::io::Read::read_to_end(&mut std::io::Read::take(reader, LIMIT), &mut body);
    }
    Some(Answer { address, is_page, body })
}

/// Refuses what is not on the public internet, and addresses with a name and password in them, which
/// would be sent. It sees every request: the page, its icon and each redirect.
#[derive(Debug, Default)]
struct PublicOnly(DefaultResolver);

impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if uri.authority().is_some_and(|authority| authority.as_str().contains('@')) {
            return Err(ureq::Error::HostNotFound);
        }
        let found = self.0.resolve(uri, config, timeout)?;
        let mut public = self.empty();
        for address in found.iter().filter(|address| is_public(address.ip())) {
            public.push(*address);
        }
        if public.is_empty() { Err(ureq::Error::HostNotFound) } else { Ok(public) }
    }
}

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            let is_shared = a == 100 && (64..128).contains(&b);
            !(a == 0
                || is_shared
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast())
        }
        IpAddr::V6(ip) => match ip.to_ipv4() {
            // Also `::1` and `::`, which read as addresses in 0.0.0.0/8.
            Some(inner) => is_public(inner.into()),
            None => !(ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast()),
        },
    }
}

fn icon(agent: &Agent, page: &Url, named: Option<&str>) -> Option<String> {
    let usual = page.join("/favicon.ico").ok();
    let named = named.and_then(|href| page.join(href).ok());
    named.into_iter().chain(usual).find_map(|address| {
        let bytes = match address.scheme() {
            "data" => t3_markdown::written_out(address.as_str())?,
            _ => get(agent, &address, "image/*")?.body,
        };
        small(&bytes)
    })
}

fn small(bytes: &[u8]) -> Option<String> {
    let limits = ImageLimits::new().with_max_source_side(4096);
    let (width, height, rgba) = rune::raster_rgba_contain(bytes, ICON_SIDE, ICON_SIDE, limits)
        .or_else(|_| rune::svg_rgba_with_options(bytes, &SvgRasterOptions::new(ICON_SIDE)))
        .ok()?;
    Some(STANDARD.encode(encode_png_rgba8(width, height, &rgba).ok()?))
}

#[derive(Debug, Default, PartialEq)]
struct Head {
    title: Option<String>,
    icon: Option<String>,
}

/// Reads the head of a page, however carelessly it is written.
fn head(html: &str) -> Head {
    let (mut shared, mut own) = (None, None);
    let (mut icon, mut touch_icon) = (None, None);
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            let Some(end) = rest.find("-->") else { break };
            rest = &rest[end + 3..];
            continue;
        }
        if !rest[1..].starts_with(|c: char| c == '/' || c.is_ascii_alphabetic()) {
            rest = &rest[1..];
            continue;
        }
        // One without an end takes in all that follows it.
        let Some(tag) = t3_markdown::tag(rest) else { break };
        rest = &rest[tag.end..];
        match (&*tag.name, tag.closing) {
            ("head", true) | ("body", false) => break,
            (name @ ("title" | "script" | "style" | "noscript"), false) => {
                let Some(end) = closing(rest, name) else { break };
                if name == "title" && own.is_none() {
                    own = words(&rest[..end]);
                }
                rest = &rest[end..];
            }
            ("meta", false) if shared.is_none() => {
                let names = |key| {
                    tag.written(key).is_some_and(|it| it.trim().eq_ignore_ascii_case("og:title"))
                };
                if names("property") || names("name") {
                    shared = tag.written("content").and_then(words);
                }
            }
            ("link", false) => {
                let is = |kind: &str| {
                    let kinds = tag.written("rel").unwrap_or_default().split_whitespace();
                    kinds.into_iter().any(|it| it.eq_ignore_ascii_case(kind))
                };
                let href = || tag.attribute("href").filter(|href| !href.trim().is_empty());
                if icon.is_none() && is("icon") {
                    icon = href();
                } else if touch_icon.is_none() && is("apple-touch-icon") {
                    touch_icon = href();
                }
            }
            _ => {}
        }
    }
    Head { title: shared.or(own), icon: icon.or(touch_icon) }
}

/// Where `</name` stands.
fn closing(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</").map(|(at, _)| at).find(|at| {
        let after = html.as_bytes().get(at + 2..at + 2 + name.len());
        after.is_some_and(|after| after.eq_ignore_ascii_case(name.as_bytes()))
    })
}

/// One line of plain words out of what a page or a message wrote, or None when there are none.
pub(crate) fn words(written: &str) -> Option<String> {
    let start =
        written.char_indices().nth(TITLE_LENGTH * 10).map_or(written, |(at, _)| &written[..at]);
    let text = unescape(start);
    // In an encoding this does not read.
    if text.contains('\u{fffd}') {
        return None;
    }
    // Marks that turn the direction of text could make a title look like another one.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let shown: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !hidden(*c))
        .collect();
    let mut line = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((at, _)) = line.char_indices().nth(TITLE_LENGTH) {
        line.truncate(at);
        line = format!("{}…", line.trim_end());
    }
    (!line.is_empty()).then_some(line)
}

/// Writes out `&amp;`, `&#8217;` and the rest. Markdown has the same references as HTML, so its
/// reader knows every name.
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let is_name = |name: &str| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#');
        let end = rest.find(';').filter(|end| *end <= 32 && is_name(&rest[1..*end]));
        let written = &rest[..end.map_or(1, |end| end + 1)];
        // Between letters, as a space on its own would be dropped.
        match parse(&format!("x{written}x")).as_slice() {
            [Block::Para(read)] if read.text.len() > 2 => {
                out.push_str(&read.text[1..read.text.len() - 1])
            }
            _ => out.push_str(written),
        }
        rest = &rest[written.len()..];
    }
    out + rest
}

/// The host of an address, with a port that is not the usual one.
pub(crate) fn host(address: &str) -> Option<String> {
    let address = Url::parse(address).ok()?;
    let host = match address.host()? {
        Host::Domain(name) => name.strip_prefix("www.").unwrap_or(name).to_owned(),
        ip => ip.to_string(),
    };
    Some(address.port().map_or(host.clone(), |port| format!("{host}:{port}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_is_read_however_it_is_written() {
        let title = |html: &str| head(html).title;
        let shared = "<!doctype html><HEAD><!-- <title>Old</title> -->\
                      <script>document.write('<title>Script</title>')</script>\
                      <title>Own</title><META content='Tom &amp; Ann&rsquo;s\n  \"plan\"' property=og:title>";
        assert_eq!(title(shared).as_deref(), Some("Tom & Ann\u{2019}s \"plan\""));
        assert_eq!(
            title("<title>\n  Q3 &mdash; a&nbsp;b &#38; &bogus; 5 < 6\n</TITLE>").as_deref(),
            Some("Q3 \u{2014} a b & &bogus; 5 < 6")
        );
        assert_eq!(
            title("<meta property=\"og:title\" content=\" \"><title>Own</title>").as_deref(),
            Some("Own")
        );
        assert_eq!(title("<title>&lt;b&gt;&amp;lt;</title>").as_deref(), Some("<b>&lt;"));
        assert_eq!(title("<title>a\u{202e}b\u{0}c</title>").as_deref(), Some("abc"));
        for none in [
            "",
            "<title>",
            "<title></title>",
            "<title>never closed",
            "<p>5 < 6</p>",
            "<a href=\"",
            "<body><svg><title>Logo</title></svg>",
            "<title>caf\u{fffd}</title>",
        ] {
            assert_eq!(title(none), None, "{none}");
        }
        let long = title(&format!("<title>{}</title>", "é".repeat(5000))).unwrap();
        assert_eq!(long.chars().count(), TITLE_LENGTH + 1);
    }

    #[test]
    fn the_page_names_its_icon() {
        let icon = |html: &str| head(html).icon;
        let html = "<link rel=apple-touch-icon href=/touch.png><link rel='mask-icon' href=/mask.svg>\
                    <link href=\"/i.svg?a=1&amp;b=2\" rel=\"Shortcut ICON\"><link rel=icon href=/late.png>";
        assert_eq!(icon(html).as_deref(), Some("/i.svg?a=1&b=2"));
        assert_eq!(
            icon("<link rel=apple-touch-icon href=/touch.png>").as_deref(),
            Some("/touch.png")
        );
        assert_eq!(icon("<link rel=stylesheet href=/a.css>"), None);
    }

    #[test]
    fn only_public_addresses_are_asked() {
        for inside in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.1.1",
            "0.0.0.0",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(!is_public(inside.parse().unwrap()), "{inside}");
        }
        for outside in ["1.1.1.1", "172.32.0.1", "100.63.0.1", "2606:4700::1111"] {
            assert!(is_public(outside.parse().unwrap()), "{outside}");
        }
    }

    #[test]
    fn a_name_and_password_are_never_sent() {
        let is_asked = |address: &str| {
            let (uri, config) = (address.parse().unwrap(), ureq::config::Config::default());
            PublicOnly::default().resolve(&uri, &config, NextTimeout::default()).is_ok()
        };
        assert!(is_asked("https://1.1.1.1/@name"));
        assert!(!is_asked("https://name:secret@1.1.1.1/"));
        assert!(!is_asked("https://name@1.1.1.1/"));
    }

    #[test]
    fn a_page_on_this_machine_is_never_asked() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let port = server.local_addr().unwrap().port();
        for host in ["127.0.0.1", "localhost", "2130706433"] {
            assert_eq!(read(&format!("http://{host}:{port}/")), None);
        }
        assert!(server.accept().is_err());
    }
}
