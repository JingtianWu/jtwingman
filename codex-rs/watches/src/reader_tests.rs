use std::net::IpAddr;

use codex_scheduler::CheckOutcome;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::html_text::html_to_text;
use super::*;
use crate::InvalidWatch;
use crate::Watch;
use crate::resolve;
use crate::tests::quiet;

/// A reader that may also read the local stand-in `server`.
fn reading(server: &MockServer) -> HttpReader {
    HttpReader {
        test_server: Some(*server.address()),
        deadline: READ_DEADLINE,
        lookup: Lookup::System,
    }
}

/// The stand-in server answers `route` with `answer`.
async fn serve(server: &MockServer, route: &str, answer: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(answer)
        .mount(server)
        .await;
}

fn redirect_to(location: &str) -> ResponseTemplate {
    ResponseTemplate::new(302).insert_header("Location", location)
}

fn html(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "text/html; charset=utf-8")
}

#[test]
fn a_watch_url_must_be_public_http() {
    let cases = [
        ("https", "https://shop.example/kettle", Ok(())),
        ("http with a port", "http://example.com:8080/a?b=c", Ok(())),
        ("a public address", "http://93.184.215.14/", Ok(())),
        ("ftp", "ftp://example.com/file", Err(InvalidWatch::Url)),
        ("a file", "file:///etc/hosts", Err(InvalidWatch::Url)),
        (
            "a password",
            "https://jt:secret@example.com/",
            Err(InvalidWatch::Url),
        ),
        (
            "a backslash",
            "https://example.com\\@127.0.0.1/",
            Err(InvalidWatch::Url),
        ),
        ("not an address", "kettle", Err(InvalidWatch::Url)),
        ("loopback", "http://127.0.0.1:9/", Err(InvalidWatch::Url)),
        (
            "IPv4 in IPv6",
            "http://[::ffff:10.0.0.1]/",
            Err(InvalidWatch::Url),
        ),
    ];
    let checked: Vec<_> = cases
        .iter()
        .map(|(case, url, _)| {
            let watch = Watch::PageChange {
                url: url.to_string(),
            };
            (*case, watch.validate())
        })
        .collect();
    let expected: Vec<_> = cases
        .iter()
        .map(|(case, _, result)| (*case, *result))
        .collect();
    assert_eq!(checked, expected);

    let refusals: Vec<_> = [
        "https://example.com\\@127.0.0.1/",
        "ftp://example.com/file",
        "https://jt:secret@example.com/",
        "kettle",
    ]
    .iter()
    .map(|url| HttpReader::PUBLIC.page_address(url).err())
    .collect();
    assert_eq!(
        refusals,
        vec![
            Some(
                "https://example.com\\@127.0.0.1/ is not a page address: it has a backslash"
                    .to_string()
            ),
            Some("ftp://example.com/file is not an http or https address".to_string()),
            Some("https://jt:secret@example.com/ has a name or password in it".to_string()),
            Some("kettle is not a page address: relative URL without a base".to_string()),
        ]
    );
}

#[tokio::test]
async fn non_public_addresses_are_refused() {
    let mut refusals = Vec::new();
    for url in [
        "http://127.0.0.1:9/",
        "http://10.1.2.3/",
        "http://169.254.169.254/latest/meta-data/",
        "http://100.64.0.1/",
        "http://[::ffff:10.0.0.1]/",
        "http://[::1]/",
        "http://[fd00::1]/",
    ] {
        refusals.push(HttpReader::PUBLIC.read(url).await);
    }
    assert_eq!(
        refusals,
        vec![
            Err("http://127.0.0.1:9/ is not a public address: 127.0.0.1 is loopback".to_string()),
            Err("http://10.1.2.3/ is not a public address: 10.1.2.3 is private".to_string()),
            Err(
                "http://169.254.169.254/latest/meta-data/ is not a public address: \
                 169.254.169.254 is link-local"
                    .to_string()
            ),
            Err(
                "http://100.64.0.1/ is not a public address: 100.64.0.1 is shared address space"
                    .to_string()
            ),
            Err(
                "http://[::ffff:10.0.0.1]/ is not a public address: ::ffff:10.0.0.1 is an IPv4 \
                 address inside IPv6 (10.0.0.1 is private)"
                    .to_string()
            ),
            Err("http://[::1]/ is not a public address: ::1 is loopback".to_string()),
            Err("http://[fd00::1]/ is not a public address: fd00::1 is private".to_string()),
        ]
    );

    // A host name is judged by the addresses it resolves to.
    let by_name = HttpReader::PUBLIC.read("http://localhost:9/").await;
    assert!(
        by_name
            .as_ref()
            .is_err_and(|why| why.starts_with("http://localhost:9/ is not a public address: ")),
        "{by_name:?}"
    );

    let addresses = [
        "8.8.8.8",
        "192.0.0.9",
        "2606:4700:4700::1111",
        "2001:4:112::1",
        "0.0.0.0",
        "224.0.0.1",
        "240.0.0.1",
        "192.168.1.1",
        "172.16.0.1",
        "fe80::1",
        "ff02::1",
        "2002:a00:1::1",
        "2001::1",
        "64:ff9b::a00:1",
        "fec0::1",
    ];
    let judged: Vec<_> = addresses
        .iter()
        .map(|address| {
            let ip: IpAddr = address.parse().unwrap();
            (*address, non_public(ip))
        })
        .collect();
    let why = |why: &str| Some(why.to_string());
    assert_eq!(
        judged,
        vec![
            ("8.8.8.8", None),
            ("192.0.0.9", None),
            ("2606:4700:4700::1111", None),
            ("2001:4:112::1", None),
            ("0.0.0.0", why("unspecified")),
            ("224.0.0.1", why("multicast")),
            ("240.0.0.1", why("reserved")),
            ("192.168.1.1", why("private")),
            ("172.16.0.1", why("private")),
            ("fe80::1", why("link-local")),
            ("ff02::1", why("multicast")),
            ("2002:a00:1::1", why("private")),
            ("2001::1", why("private")),
            ("64:ff9b::a00:1", why("reserved")),
            ("fec0::1", why("site-local")),
        ]
    );
}

#[tokio::test]
async fn a_redirect_to_a_non_public_address_is_refused() {
    let server = MockServer::start().await;
    let base = server.uri();
    let port = server.address().port();
    serve(&server, "/admin", redirect_to("http://10.0.0.1/admin")).await;
    serve(
        &server,
        "/by-name",
        redirect_to(&format!("http://localhost:{port}/page")),
    )
    .await;
    serve(&server, "/moved", redirect_to("/page")).await;
    serve(&server, "/page", html("<p>Kettle</p>")).await;
    let reader = reading(&server);

    assert_eq!(
        reader.read(&format!("{base}/admin")).await,
        Err("http://10.0.0.1/admin is not a public address: 10.0.0.1 is private".to_string())
    );
    let by_name = reader.read(&format!("{base}/by-name")).await;
    let refused = format!("http://localhost:{port}/page is not a public address: ");
    assert!(
        by_name.as_ref().is_err_and(|why| why.starts_with(&refused)),
        "{by_name:?}"
    );
    // A redirect within the page's own server is followed.
    assert_eq!(
        reader.read(&format!("{base}/moved")).await,
        Ok(Page {
            text: "Kettle".to_string(),
            html: Some("<p>Kettle</p>".to_string()),
        })
    );
}

#[tokio::test]
async fn redirects_with_backslashes_are_refused_before_joining() {
    let server = MockServer::start().await;
    let base = server.uri();
    let reader = reading(&server);
    Mock::given(method("GET"))
        .and(path("/page"))
        .respond_with(html("<p>Must not be fetched</p>"))
        .expect(0)
        .mount(&server)
        .await;

    for (route, location) in [
        ("/relative", "\\page".to_string()),
        ("/absolute", format!("{base}\\page")),
    ] {
        serve(&server, route, redirect_to(&location)).await;
        assert_eq!(
            reader.read(&format!("{base}{route}")).await,
            Err(format!(
                "{base}{route} redirected to {location}, which is not a page address: it has a backslash"
            ))
        );
    }
}

#[tokio::test]
async fn redirect_cookies_are_kept_only_for_one_read() {
    let server = MockServer::start().await;
    let base = server.uri();
    Mock::given(method("GET"))
        .and(path("/start"))
        .and(|request: &wiremock::Request| !request.headers.contains_key("cookie"))
        .respond_with(redirect_to("/page").insert_header("Set-Cookie", "visit=yes; Path=/"))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/page"))
        .and(header("Cookie", "visit=yes"))
        .respond_with(html("<p>Kettle</p>"))
        .expect(2)
        .mount(&server)
        .await;
    let reader = reading(&server);
    for _ in 0..2 {
        assert_eq!(
            reader.read(&format!("{base}/start")).await,
            Ok(Page {
                text: "Kettle".to_string(),
                html: Some("<p>Kettle</p>".to_string()),
            })
        );
    }
}

#[tokio::test]
async fn at_most_ten_redirects() {
    let server = MockServer::start().await;
    let base = server.uri();
    for hop in 0..10 {
        serve(
            &server,
            &format!("/ten/{hop}"),
            redirect_to(&format!("/ten/{}", hop + 1)),
        )
        .await;
    }
    serve(&server, "/ten/10", html("<p>Arrived</p>")).await;
    for hop in 0..11 {
        serve(
            &server,
            &format!("/eleven/{hop}"),
            redirect_to(&format!("/eleven/{}", hop + 1)),
        )
        .await;
    }
    serve(&server, "/eleven/11", html("<p>Arrived</p>")).await;
    let reader = reading(&server);

    assert_eq!(
        reader
            .read(&format!("{base}/ten/0"))
            .await
            .map(|page| page.text),
        Ok("Arrived".to_string())
    );
    assert_eq!(
        reader.read(&format!("{base}/eleven/0")).await,
        Err(format!("{base}/eleven/0 redirected more than 10 times"))
    );
}

#[tokio::test]
async fn the_page_encoding_comes_from_header_bom_or_meta() {
    let server = MockServer::start().await;
    let base = server.uri();
    let raw = |body: Vec<u8>, content_type: &str| {
        ResponseTemplate::new(200).set_body_raw(body, content_type)
    };
    let latin = b"<p>Caf\xe9 cr\xe8me</p>".to_vec();
    serve(
        &server,
        "/header",
        raw(latin.clone(), "text/html; charset=windows-1252"),
    )
    .await;
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("<p>Café</p>".encode_utf16().flat_map(u16::to_le_bytes));
    serve(&server, "/bom", raw(utf16, "text/html")).await;
    let meta = b"<meta charset=\"iso-8859-1\"><p>Caf\xe9</p>".to_vec();
    serve(&server, "/meta", raw(meta, "text/html")).await;
    let named = "<meta charset=\"iso-8859-1\"><p>Café</p>"
        .as_bytes()
        .to_vec();
    serve(
        &server,
        "/header-over-meta",
        raw(named, "text/html; charset=utf-8"),
    )
    .await;
    let feed =
        b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><rss><channel><title>Caf\xe9</title></channel></rss>"
            .to_vec();
    serve(&server, "/feed", raw(feed, "application/rss+xml")).await;
    serve(
        &server,
        "/plain",
        raw(
            "Café\nLine two".as_bytes().to_vec(),
            "text/plain; charset=utf-8",
        ),
    )
    .await;
    let reader = reading(&server);

    let mut pages = Vec::new();
    for route in [
        "/header",
        "/bom",
        "/meta",
        "/header-over-meta",
        "/feed",
        "/plain",
    ] {
        pages.push(reader.read(&format!("{base}{route}")).await);
    }
    let page = |text: &str, html: Option<&str>| {
        Ok(Page {
            text: text.to_string(),
            html: html.map(str::to_string),
        })
    };
    assert_eq!(
        pages,
        vec![
            page("Café crème", Some("<p>Café crème</p>")),
            page("Café", Some("<p>Café</p>")),
            page("Café", Some("<meta charset=\"iso-8859-1\"><p>Café</p>")),
            page("Café", Some("<meta charset=\"iso-8859-1\"><p>Café</p>")),
            page("Café", None),
            page("Café\nLine two", None),
        ]
    );
}

#[test]
fn scripts_styles_and_head_are_not_page_text() {
    let page = r#"<!doctype html>
<html><head><title>Shop</title><style>p { color: red }</style>
<script>var shown = "<p>no</p>";</script></head>
<body><noscript>Turn on scripts</noscript><h1>Kettle</h1>
<p>Price: <b>$20</b>   today</p><script>track()</script>
<svg><text>chart</text></svg><math><mi>x</mi></math><canvas>fallback</canvas>
<iframe src="/ad">frame</iframe><template><p>later</p></template>
<ul><li>Steel</li><li>1.7 l</li></ul><div>Line one<br>Line two</div>
<table><tr><td>Size</td><td>Large</td></tr></table>
<pre>  a   b
c</pre></body></html>"#;
    assert_eq!(
        html_to_text(page),
        "Kettle\nPrice: $20 today\nSteel\n1.7 l\nLine one\nLine two\nSize Large\na b\nc"
    );
}

#[tokio::test]
async fn a_refused_or_failed_fetch_fails_the_check() {
    let server = MockServer::start().await;
    let base = server.uri();
    serve(
        &server,
        "/missing",
        ResponseTemplate::new(404).set_body_string("Not here"),
    )
    .await;
    serve(&server, "/empty", html("")).await;
    serve(
        &server,
        "/picture",
        ResponseTemplate::new(200).set_body_raw(vec![0x89, b'P', b'N', b'G'], "image/png"),
    )
    .await;
    serve(&server, "/page", html("<p>In stock</p>")).await;

    let mut outcomes = Vec::new();
    for url in [
        format!("{base}/missing"),
        format!("{base}/empty"),
        format!("{base}/picture"),
        format!("{base}/page"),
    ] {
        let watch = json!({ "kind": "textAppears", "url": url, "text": "In stock" });
        let check = resolve(&watch, reading(&server)).expect("a text watch");
        outcomes.push(check.run(/*state*/ None).await);
    }
    let local = json!({ "kind": "textAppears", "url": base, "text": "In stock" });
    let check = resolve(&local, HttpReader::PUBLIC).expect("a text watch");
    outcomes.push(check.run(/*state*/ None).await);

    let failed = |error: String| CheckOutcome::Failed { error };
    assert_eq!(
        outcomes,
        vec![
            failed(format!("{base}/missing answered 404 Not Found")),
            failed(format!("{base}/empty answered with an empty page")),
            failed(format!("{base}/picture is not a text page (image/png)")),
            quiet(json!({ "present": true })),
            failed(format!(
                "{base} is not a public address: 127.0.0.1 is loopback"
            )),
        ]
    );
}

#[tokio::test]
async fn a_read_has_one_deadline_across_its_redirects() {
    let server = MockServer::start().await;
    let base = server.uri();
    // Each answer comes well within the per-request limit, but together they take too long.
    let slow = std::time::Duration::from_millis(800);
    serve(&server, "/a", redirect_to("/b").set_delay(slow)).await;
    serve(&server, "/b", redirect_to("/c").set_delay(slow)).await;
    serve(&server, "/c", html("<p>In stock</p>").set_delay(slow)).await;
    let reader = HttpReader {
        test_server: Some(*server.address()),
        deadline: std::time::Duration::from_secs(2),
        lookup: Lookup::System,
    };

    assert_eq!(
        reader.read(&format!("{base}/a")).await,
        Err(format!("{base}/a could not be read within 2 seconds"))
    );
}

#[tokio::test]
async fn a_page_past_the_size_cap_fails_the_check() {
    let server = MockServer::start().await;
    let base = server.uri();
    let mut body = b"<p>".to_vec();
    body.resize(MAX_PAGE_BYTES + 1, b'a');
    serve(
        &server,
        "/big",
        ResponseTemplate::new(200).set_body_raw(body, "text/html"),
    )
    .await;
    serve(&server, "/page", html("<p>In stock</p>")).await;

    assert_eq!(
        reading(&server).read(&format!("{base}/big")).await,
        Err(format!("{base}/big is larger than 10 MB"))
    );
    assert!(reading(&server).read(&format!("{base}/page")).await.is_ok());
}

/// What the connection resolver answers for `host`: its addresses, or why it refuses them.
async fn connection_answer(host: &str) -> Result<Vec<IpAddr>, String> {
    let name = host.parse::<Name>().map_err(|error| error.to_string())?;
    let resolver = PublicResolver {
        lookup: Lookup::System,
    };
    match resolver.resolve(name).await {
        Ok(addresses) => Ok(addresses.map(|address| address.ip()).collect()),
        Err(error) => Err(error.to_string()),
    }
}

/// The resolver a read's connection uses refuses a name with an address that is not public, so a
/// name that answers differently when the connection is made than when it was checked is still
/// refused; a public answer goes through. The names are addresses or `localhost`, which resolve
/// with no DNS query.
#[tokio::test]
async fn the_connection_resolver_refuses_non_public_answers() {
    let mut answers = Vec::new();
    for host in [
        "127.0.0.1",
        "10.1.2.3",
        "169.254.169.254",
        "::1",
        "93.184.215.14",
    ] {
        answers.push(connection_answer(host).await);
    }
    assert_eq!(
        answers,
        vec![
            Err("127.0.0.1 is not a public address: 127.0.0.1 is loopback".to_string()),
            Err("10.1.2.3 is not a public address: 10.1.2.3 is private".to_string()),
            Err(
                "169.254.169.254 is not a public address: 169.254.169.254 is link-local"
                    .to_string()
            ),
            Err("::1 is not a public address: ::1 is loopback".to_string()),
            Ok(vec!["93.184.215.14".parse::<IpAddr>().expect("address")]),
        ]
    );
    // `localhost` answers 127.0.0.1, ::1 or both, in the order the system gives.
    let localhost = connection_answer("localhost").await;
    assert!(
        localhost.as_ref().is_err_and(|why| {
            why.starts_with("localhost is not a public address: ") && why.ends_with(" is loopback")
        }),
        "{localhost:?}"
    );
}

/// A connection made through the resolver to a name that resolves to the stand-in server's
/// loopback address is refused before it is made: no request reaches the server.
#[tokio::test]
async fn a_connection_through_the_resolver_never_reaches_a_loopback_server() {
    let server = MockServer::start().await;
    serve(&server, "/", html("<p>never read</p>")).await;
    let client = Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(PublicResolver {
            lookup: Lookup::System,
        }))
        .build()
        .expect("client");
    let url = Url::parse(&format!("http://localhost:{}/", server.address().port())).expect("url");
    let refused = match client.get(url.clone()).send().await {
        Ok(response) => Ok(response.status()),
        Err(error) => Err(unreadable(&url, error)),
    };
    assert!(
        refused
            .as_ref()
            .is_err_and(|why| why.contains("localhost is not a public address: ")),
        "{refused:?}"
    );
    assert_eq!(
        server
            .received_requests()
            .await
            .map(|requests| requests.len()),
        Some(0)
    );
}

/// A name that answers with a public address when the read checks it, then with loopback when
/// the connection is made (DNS rebinding), is refused at the connection: the reader's own client
/// resolves through the same refusing resolver, and no request reaches the server.
#[tokio::test]
async fn a_name_rebound_to_loopback_after_the_check_is_refused_at_the_connection() {
    let server = MockServer::start().await;
    serve(&server, "/", html("<p>never read</p>")).await;
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&lookups);
    let reader = HttpReader {
        test_server: None,
        deadline: READ_DEADLINE,
        lookup: Lookup::Answers(Arc::new(move |_host| {
            if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                vec![IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14))]
            } else {
                vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]
            }
        })),
    };
    let url = format!("http://rebind.test:{}/", server.address().port());
    let read = reader.read(&url).await;
    assert!(
        read.as_ref()
            .is_err_and(|why| why.starts_with(&format!("could not read {url}: "))
                && why.ends_with("rebind.test is not a public address: 127.0.0.1 is loopback")),
        "{read:?}"
    );
    assert_eq!(
        (
            lookups.load(std::sync::atomic::Ordering::SeqCst),
            server
                .received_requests()
                .await
                .map(|requests| requests.len()),
        ),
        (2, Some(0))
    );
}
