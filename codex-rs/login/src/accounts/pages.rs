//! The pages a browser sign-in ends on: success or an error, naming the provider.

/// A response body with its type.
pub struct Page {
    pub content_type: &'static str,
    pub body: String,
}

pub fn text(body: &str) -> Page {
    Page {
        content_type: "text/plain; charset=utf-8",
        body: body.to_string(),
    }
}

/// The page after a stored sign-in.
pub fn success(provider: &str) -> Page {
    html(
        &format!("Signed in to {provider}"),
        "You can close this tab and return to JT.",
    )
}

/// The page after a failed sign-in.
pub fn error(provider: &str, message: &str) -> Page {
    html(&format!("Signing in to {provider} failed"), message)
}

fn html(heading: &str, message: &str) -> Page {
    let (heading, message) = (escape(heading), escape(message));
    Page {
        content_type: "text/html; charset=utf-8",
        body: format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" \
             content=\"width=device-width, initial-scale=1\"><title>JT: {heading}</title><style>\
             body{{font-family:system-ui,sans-serif;margin:0;min-height:100vh;display:grid;\
             place-items:center;background:#f6f6f4;color:#1d1d1b}}main{{max-width:28rem;\
             padding:2rem}}h1{{font-size:1.4rem}}@media (prefers-color-scheme:dark){{body{{\
             background:#1b1b1a;color:#ececea}}}}</style></head><body><main><h1>{heading}</h1>\
             <p>{message}</p></main></body></html>"
        ),
    }
}

/// HTML text for a value that may come from the provider.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            c => escaped.push(c),
        }
    }
    escaped
}
