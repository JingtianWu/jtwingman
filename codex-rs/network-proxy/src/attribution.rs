use crate::state::NetworkProxyState;
use rama_core::Service;
use rama_core::error::BoxError;
use rama_core::extensions::ExtensionsMut;
use rama_tcp::TcpStream;
use std::sync::Arc;

pub(crate) struct BindConnectionAttribution<S> {
    inner: S,
    state: Arc<NetworkProxyState>,
}

impl<S> BindConnectionAttribution<S> {
    pub(crate) fn new(inner: S, state: Arc<NetworkProxyState>) -> Self {
        Self { inner, state }
    }
}

impl<S> Service<TcpStream> for BindConnectionAttribution<S>
where
    S: Service<TcpStream>,
    S::Error: Into<BoxError>,
{
    type Output = S::Output;
    type Error = BoxError;

    async fn serve(&self, mut stream: TcpStream) -> Result<Self::Output, Self::Error> {
        let state = self.state.as_ref().clone();
        stream.extensions_mut().insert(Arc::new(state));
        self.inner.serve(stream).await.map_err(Into::into)
    }
}
