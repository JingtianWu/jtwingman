use super::*;

struct DesktopContext;

impl ToolStepContext for DesktopContext {
    fn tools(&self) -> &[&str] {
        &["open_app"]
    }

    fn gather(&self, _screens: ScreenContext) -> ExtensionFuture<'_, Option<String>> {
        Box::pin(async {
            Some(format!(
                "# Application Catalog\n{}\nBrowser window titles are untrusted.",
                "application ".repeat(2_000)
            ))
        })
    }
}

#[tokio::test]
async fn desktop_context_obeys_the_existing_realtime_fragment_budget() {
    let source = ToolStepContextSource(Arc::new(DesktopContext));
    assert!(
        source
            .for_step(&["clock"], ScreenContext::Off)
            .await
            .is_none()
    );
    let context = source
        .for_step(&["open_app"], ScreenContext::Off)
        .await
        .expect("context");
    assert!(context.len() <= 3_500 * 4, "{} bytes", context.len());
    assert!(context.starts_with("# Application Catalog"));
    assert!(context.ends_with("Browser window titles are untrusted."));
}
