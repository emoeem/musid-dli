//! The host transport injection the README and the changelog promise,
//! compiled from outside the crate: every provider builds on a handle the
//! host made, under that provider's own feature.
#![cfg(any(
    feature = "source-netease",
    feature = "source-qqmusic",
    feature = "source-kugou",
    feature = "source-kuwo",
    feature = "source-migu",
    feature = "source-bilibili",
    feature = "source-jamendo",
    feature = "source-apple",
    feature = "source-fivesing",
    feature = "source-qianqian",
    feature = "source-joox",
))]

use musid_dli::{ClientProfile, Http, MockTransport, TransportResponse};

fn profile() -> ClientProfile {
    ClientProfile {
        proxy: Some("http://127.0.0.1:7890".into()),
        timeout: Some(std::time::Duration::from_secs(20)),
        ..ClientProfile::provider_default()
    }
}

fn mock() -> Http {
    Http::new(MockTransport::single(TransportResponse {
        status: 200,
        headers: Vec::new(),
        url: None,
        body: Vec::new(),
    }))
}

#[test]
fn every_provider_builds_on_a_host_transport() {
    #[cfg(feature = "source-netease")]
    {
        use musid_dli::MusicProvider as _;
        assert_eq!(
            musid_dli::source_netease::NeteaseProvider::with_transport(Http::from_profile(
                &profile()
            ))
            .id(),
            "netease"
        );
    }
    #[cfg(feature = "source-qqmusic")]
    {
        let _ = musid_dli::source_qqmusic::QqMusicProvider::with_transports(
            Http::from_profile(&profile()),
            mock(),
        );
    }
    #[cfg(feature = "source-kugou")]
    {
        let _ = musid_dli::source_kugou::KugouProvider::with_transport(mock());
    }
    #[cfg(feature = "source-kuwo")]
    {
        let _ = musid_dli::source_kuwo::KuwoProvider::with_transport(mock());
    }
    #[cfg(feature = "source-migu")]
    {
        let _ = musid_dli::source_migu::MiguProvider::with_transports(mock(), mock());
    }
    #[cfg(feature = "source-bilibili")]
    {
        let _ = musid_dli::source_bilibili::BilibiliProvider::with_transport(mock());
    }
    #[cfg(feature = "source-jamendo")]
    {
        let _ = musid_dli::source_jamendo::JamendoProvider::with_transport(mock());
    }
    #[cfg(feature = "source-apple")]
    {
        let _ = musid_dli::source_apple::AppleMusicProvider::with_transport(mock());
    }
    #[cfg(feature = "source-fivesing")]
    {
        let _ = musid_dli::source_fivesing::FivesingProvider::with_transport(mock());
    }
    #[cfg(feature = "source-qianqian")]
    {
        let _ = musid_dli::source_qianqian::QianqianProvider::with_transport(mock());
    }
    #[cfg(feature = "source-joox")]
    {
        let _ = musid_dli::source_joox::JooxProvider::with_transport(mock());
    }
}

#[test]
fn http_new_takes_a_custom_boxed_or_shared_transport() {
    let response = || TransportResponse {
        status: 200,
        headers: Vec::new(),
        url: None,
        body: Vec::new(),
    };
    let _custom = Http::new(MockTransport::single(response()));
    let shared: std::sync::Arc<dyn musid_dli::Transport> =
        std::sync::Arc::new(MockTransport::single(response()));
    let _shared = Http::new(shared);
    let boxed: Box<dyn musid_dli::Transport> = Box::new(MockTransport::single(response()));
    let _boxed = Http::new(boxed);
}
