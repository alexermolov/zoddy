use gpui::{Action, IntoElement, ParentElement};
use language_model::LanguageModelRegistry;
use ui::prelude::*;

use crate::AgentPanelOnboardingCard;

pub struct AgentPanelOnboarding {
    has_configured_providers: bool,
}

impl AgentPanelOnboarding {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.subscribe(
            &LanguageModelRegistry::global(cx),
            |this: &mut Self, _registry, event: &language_model::Event, cx| match event {
                language_model::Event::ProviderStateChanged(_)
                | language_model::Event::AddedProvider(_)
                | language_model::Event::RemovedProvider(_)
                | language_model::Event::ProvidersChanged => {
                    this.has_configured_providers = Self::has_configured_providers(cx)
                }
                _ => {}
            },
        )
        .detach();

        Self {
            has_configured_providers: Self::has_configured_providers(cx),
        }
    }

    fn has_configured_providers(cx: &App) -> bool {
        LanguageModelRegistry::read_global(cx)
            .visible_providers()
            .iter()
            .any(|provider| provider.is_authenticated(cx))
    }
}

impl Render for AgentPanelOnboarding {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let message = if self.has_configured_providers {
            "The agent is ready to use your configured local models."
        } else {
            "Run Ollama, LM Studio, or llama.cpp locally, then configure a model."
        };
        AgentPanelOnboardingCard::new()
            .child(
                v_flex()
                    .gap_2()
                    .child(Label::new("Local AI models"))
                    .child(Label::new(message).color(Color::Muted))
                    .child(
                        Button::new("configure-local-models", "Configure Local Models")
                            .style(ButtonStyle::Outlined)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    zed_actions::agent::OpenSettings.boxed_clone(),
                                    cx,
                                );
                            }),
                    ),
            )
    }
}
