use island_core::{
    activity::{ChannelPolicy, ExpandedSize, InterruptionLevel},
    layout::{self, Monospace, Paint, Slot},
    prefs::PreviewRequest,
    stage::preview::{Mode, settled},
};
use island_script::PluginHost;

/// Go through the live VM and lay out the returned business View for every supported level.
pub fn check(host: &PluginHost, id: &str, channel: &str, expected: &str) {
    let spec = host.plugins().iter().find(|p| p.id == id).unwrap();
    let requests = match spec.policy.channels[channel] {
        ChannelPolicy::Activity { .. } => vec![PreviewRequest::Activity {
            channel: channel.into(),
        }],
        ChannelPolicy::Alert { .. } => [
            InterruptionLevel::Peek,
            InterruptionLevel::Banner,
            InterruptionLevel::Prominent,
        ]
        .into_iter()
        .map(|level| PreviewRequest::Alert {
            channel: channel.into(),
            level,
        })
        .collect(),
    };
    for request in requests {
        let activity = matches!(request, PreviewRequest::Activity { .. });
        let prominent = matches!(
            request,
            PreviewRequest::Alert {
                level: InterruptionLevel::Prominent,
                ..
            }
        );
        let response = host
            .router()
            .request_preview(id, request)
            .unwrap()
            .wait()
            .unwrap();
        if activity {
            assert!(response.views.minimal.is_some(), "{id}/{channel}");
            let stage = settled(&response, Mode::Vertical, None, Monospace).unwrap();
            let slot = if response.views.compact_vertical.is_some() {
                Slot::CompactVertical
            } else {
                Slot::Minimal
            };
            let mut drawn = false;
            stage.draw_commands(|cmd| drawn |= cmd.path.slot == slot);
            assert!(drawn, "{id}/{channel}: {slot:?}");
        }
        let views = response.views;
        assert!(
            response.accent.is_some() && views.compact_leading.is_some(),
            "{id}/{channel}"
        );
        let tier = if prominent {
            ExpandedSize::Xl
        } else {
            views.expanded.size
        };
        let expanded = layout::expanded(&views, tier, 1920., &Monospace);
        assert!(
            expanded
                .primitives
                .iter()
                .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(expected))),
            "{id}/{channel} missing {expected}"
        );
    }
}
