//! The one place that joins an app to the interface packages of its project.

/// Make `$app` the program Home starts. The app's project has the interface
/// packages in `wit/` and `wit-bindgen` in its `Cargo.toml`, as `elastos capsule
/// init` writes them. The built app asks for the packages it calls and no other;
/// `wit_interfaces` in its `capsule.json` names them, and Home gives it exactly
/// those. `$app` has [`App`](crate::App) and `Default`.
///
/// An app of Home's own release can name the folder of the whole interface
/// instead, as the apps of Home do whose `capsule.json` names it by one digest.
#[macro_export]
macro_rules! export_app {
    ($app:ty) => {
        $crate::export_app!(@app $app; {
            path: ["wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1"],
            inline: "package elastos:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; }",
            world: "elastos:app/app",
            generate_all,
        }; elastos::core, elastos::ui::ui, elastos::modules::modules, exports::elastos::core);
    };
    ($app:ty, $wit:literal) => {
        $crate::export_app!(@app $app; { path: $wit, world: "product-capsule-v2" };
            elastos::bus, elastos::bus::ui, elastos::bus::modules, exports::elastos::bus);
    };
    (@app $app:ty; { $($wit:tt)* };
        $($core:ident)::+, $($ui:ident)::+, $($modules:ident)::+, $($exports:ident)::+) => {
        type ElastosExportedApp = $app;

        mod elastos_exported_app {
            wit_bindgen::generate!({ $($wit)* });

            use $($core)::+::types::{BusError, Event as BusEvent, InvokeRequest};
            use $($core)::+::{capabilities, clock, identity, providers, random, runtime};
            use $($modules)::+;
            use $($ui)::+;
            use $crate::{Block, Choice, Control, Document, Event, HostError, Item, Span};

            /// Bytes asked for in one piece of a read.
            const PIECE: usize = 16 * 1024;

            struct Program;
            struct Home {
                /// The resource each permission of this run is for.
                grants: Vec<(String, String)>,
            }
            struct Incoming(wit_bindgen::StreamReader<BusEvent>);

            impl $($exports)::+::lifecycle::Guest for Program {
                async fn run(events: wit_bindgen::StreamReader<BusEvent>) -> Result<(), BusError> {
                    let mut app = super::ElastosExportedApp::default();
                    let mut home = Home { grants: Vec::new() };
                    let mut events = Incoming(events);
                    let ended = $crate::run(&mut app, &mut home, &mut events);
                    ended.await.map_err(to_bus_error)
                }
            }

            impl $crate::Events for Incoming {
                async fn next(&mut self) -> Option<Event> {
                    loop {
                        return Some(match self.0.next().await? {
                            BusEvent::StopRequested => return None,
                            // Raw keys belong to a terminal, which this app has not.
                            BusEvent::UserInput(_) => continue,
                            BusEvent::Message(bytes) => Event::Message(bytes),
                            BusEvent::GrantRevoked(id) => Event::GrantRevoked(id),
                            BusEvent::Opened => Event::Opened,
                            BusEvent::Closed => Event::Closed,
                            BusEvent::Pressed(action) => Event::Pressed(action),
                            BusEvent::TextSubmitted((action, text)) => {
                                Event::text_submitted(action, text)
                            }
                            BusEvent::TabSelected(action) => Event::TabSelected(action),
                            BusEvent::Confirmed(action) => Event::Confirmed(action),
                            BusEvent::ToggleChanged((action, on)) => {
                                Event::ToggleChanged { action, on }
                            }
                            BusEvent::SelectChanged((action, option)) => {
                                Event::SelectChanged { action, option }
                            }
                            BusEvent::FilePicked((action, grant)) => {
                                Event::FilePicked { action, grant }
                            }
                            BusEvent::Cancelled(action) => Event::Cancelled(action),
                        });
                    }
                }
            }

            /// Every byte of one answer, or none.
            async fn whole(
                request: InvokeRequest,
                mut read: $crate::WholeRead,
            ) -> Result<Vec<u8>, HostError> {
                let answer = providers::invoke(request, None).await;
                let (_, mut stream, ending) = answer.map_err(to_host_error)?;
                loop {
                    let (result, piece) = stream.read(Vec::with_capacity(PIECE)).await;
                    read.push(&piece)?;
                    match result {
                        wit_bindgen::StreamResult::Complete(_) => {}
                        wit_bindgen::StreamResult::Dropped => break,
                        wit_bindgen::StreamResult::Cancelled => {
                            return Err(HostError::Unavailable("the read was cut short".into()));
                        }
                    }
                }
                read.finish(ending.await.map_err(to_host_error))
            }

            impl $crate::Bus for Home {
                async fn request_grant<'a>(
                    &'a mut self,
                    resource: &'a str,
                    actions: &'a [&'a str],
                    reason: &'a str,
                ) -> Result<$crate::Grant, HostError> {
                    let actions = actions.iter().map(|action| action.to_string()).collect();
                    let asked = capabilities::request(resource.into(), actions, reason.into());
                    let grant = asked.await.map_err(to_host_error)?;
                    self.grants.push((grant.id.clone(), grant.resource.clone()));
                    Ok($crate::Grant {
                        id: grant.id,
                        resource: grant.resource,
                        actions: grant.actions,
                        expires_at_ms: grant.expires_at_ms,
                    })
                }

                async fn read_bytes<'a>(
                    &'a mut self,
                    grant: &'a str,
                    max_bytes: usize,
                ) -> Result<Vec<u8>, HostError> {
                    let read = $crate::WholeRead::new(max_bytes)?;
                    // A grant this run did not ask for is a file the person
                    // handed over, or none at all. Home knows which.
                    let held = self.grants.iter().find(|(id, _)| id == grant);
                    let resource = match held {
                        Some((_, resource)) => resource.clone(),
                        None => $crate::SHARED_FILE.into(),
                    };
                    let request = InvokeRequest {
                        resource,
                        operation: "read".into(),
                        grant: Some(grant.into()),
                        params: format!(r#"{{"max_bytes":{max_bytes}}}"#).into_bytes(),
                    };
                    whole(request, read).await
                }

                fn call(
                    &mut self,
                    call: $crate::Call,
                ) -> impl std::future::Future<Output = Result<Vec<u8>, HostError>> + 'static {
                    let request = InvokeRequest {
                        resource: call.resource,
                        operation: call.operation,
                        grant: Some(call.grant),
                        params: call.params,
                    };
                    async move { whole(request, $crate::WholeRead::new($crate::ANSWER_MAX)?).await }
                }

                fn sleep(
                    &mut self,
                    ms: u64,
                ) -> impl std::future::Future<Output = ()> + 'static {
                    let until = clock::now_ms().saturating_add(ms);
                    async move { clock::sleep_until_ms(until).await }
                }

                async fn present<'a>(&'a mut self, document: &'a Document) -> Result<(), HostError> {
                    let blocks = document.blocks().iter().map(block).collect();
                    ui::present(blocks).await.map_err(to_host_error)
                }

                async fn run_part<'a>(
                    &'a mut self,
                    name: &'a str,
                    input: &'a [u8],
                ) -> Result<Vec<u8>, HostError> {
                    let parts = modules::inputs().map_err(to_host_error)?.dependencies;
                    let part = parts.into_iter().find(|part| part.name == name);
                    let bytes = part
                        .map(|part| part.bytes)
                        .ok_or_else(|| HostError::NotFound(format!("the app has no part named {name}")))?;
                    let answer = modules::instantiate(name.into(), bytes, input.into());
                    answer.await.map_err(to_host_error)
                }

                fn now_ms(&self) -> u64 {
                    clock::now_ms()
                }

                fn random_fill(&mut self, len: u32) -> Vec<u8> {
                    random::fill(len)
                }

                fn runtime_info(&self) -> $crate::RuntimeInfo {
                    let info = runtime::info();
                    $crate::RuntimeInfo {
                        abi: info.abi,
                        runtime_version: info.runtime_version,
                        capsule_cid: info.capsule_cid,
                    }
                }

                fn identity_context(&self) -> $crate::IdentityContext {
                    let who = identity::context();
                    $crate::IdentityContext {
                        principal: who.principal,
                        principal_did: who.principal_did,
                        capsule: who.capsule,
                        session: who.session,
                        device: who.device,
                    }
                }
            }

            $crate::__same_error!(to_host_error, BusError, HostError);
            $crate::__same_error!(to_bus_error, HostError, BusError);

            fn span(span: &Span) -> ui::Span {
                match span {
                    Span::Plain(text) => ui::Span::Plain(text.clone()),
                    Span::Strong(text) => ui::Span::Strong(text.clone()),
                    Span::Emphasis(text) => ui::Span::Emphasis(text.clone()),
                    Span::Code(text) => ui::Span::Code(text.clone()),
                }
            }

            fn spans(list: &[Span]) -> Vec<ui::Span> {
                list.iter().map(span).collect()
            }

            fn button(Control(action, label, grant): &Control) -> ui::Button {
                ui::Button {
                    action: action.clone(),
                    label: spans(label),
                    grant: grant.clone(),
                }
            }

            fn choice(control: &Control, state: &Choice) -> ui::Choice {
                ui::Choice {
                    control: button(control),
                    state: match state {
                        Choice::Toggle(on) => ui::ChoiceState::Toggle(*on),
                        Choice::Select { options, selected } => {
                            ui::ChoiceState::Select(ui::Selection {
                                options: options.clone(),
                                selected: selected.clone(),
                            })
                        }
                    },
                }
            }

            fn quote(paragraphs: &[Vec<Span>]) -> Vec<Vec<ui::Span>> {
                paragraphs.iter().map(|paragraph| spans(paragraph)).collect()
            }

            fn image(grant: &str, alt: &str) -> ui::Image {
                ui::Image {
                    grant: grant.into(),
                    alt: alt.into(),
                }
            }

            fn block(block: &Block) -> ui::Block {
                match block {
                    Block::Heading { level, spans: label } => {
                        ui::Block::Heading((*level, spans(label)))
                    }
                    Block::Paragraph { spans: text } => ui::Block::Paragraph(spans(text)),
                    Block::Code { text } => ui::Block::CodeBlock(text.clone()),
                    Block::Quote { paragraphs } => ui::Block::Quote(quote(paragraphs)),
                    Block::List { ordered, items } => {
                        let items = items.iter().map(|item| match item {
                            Item::Spans(text) => ui::Item::Spans(spans(text)),
                            Item::Blocks(blocks) => {
                                ui::Item::Blocks(blocks.iter().filter_map(nested).collect())
                            }
                        });
                        ui::Block::List((*ordered, items.collect()))
                    }
                    Block::Rule => ui::Block::Rule,
                    Block::Image { grant, alt } => ui::Block::Image(image(grant, alt)),
                    Block::FilePicker(control) => ui::Block::FilePickerIntent(button(control)),
                    Block::Picture { grant, alt } => ui::Block::MediaSurface(image(grant, alt)),
                    Block::Button(control) => ui::Block::Button(button(control)),
                    Block::Composer(control) => ui::Block::Composer(button(control)),
                    Block::Choice { control, state } => ui::Block::Choice(choice(control, state)),
                    Block::Tabs { tabs } => ui::Block::Tabs(
                        tabs.iter()
                            .map(|tab| ui::Tab {
                                label: spans(&tab.0),
                                content: spans(&tab.1),
                                selection: tab.2.clone().map(|action| ui::Control {
                                    action,
                                    grant: tab.3.clone(),
                                }),
                            })
                            .collect(),
                    ),
                    Block::ModalConfirm(body) => ui::Block::ModalConfirm(ui::Confirmation {
                        opener: button(&body.0),
                        prompt: spans(&body.1),
                    }),
                    Block::Table(body) => ui::Block::Table(ui::Table {
                        headers: body.0.clone(),
                        rows: body.1.clone(),
                    }),
                    Block::Card(body) => ui::Block::Card(ui::Card {
                        title: body.0.clone(),
                        body: body.1.clone(),
                    }),
                    Block::StatusBadge(body) => ui::Block::StatusBadge(ui::StatusBadge {
                        label: body.0.clone(),
                        state: body.1.clone(),
                    }),
                }
            }

            /// A block inside a list. `Document` lets no other kind in, so
            /// nothing is left out here.
            fn nested(block: &Block) -> Option<ui::Nested> {
                Some(match block {
                    Block::Heading { level, spans: label } => {
                        ui::Nested::Heading((*level, spans(label)))
                    }
                    Block::Paragraph { spans: text } => ui::Nested::Paragraph(spans(text)),
                    Block::Code { text } => ui::Nested::CodeBlock(text.clone()),
                    Block::Quote { paragraphs } => ui::Nested::Quote(quote(paragraphs)),
                    Block::List { ordered, items } => {
                        let items = items.iter().filter_map(|item| match item {
                            Item::Spans(text) => Some(spans(text)),
                            Item::Blocks(_) => None,
                        });
                        ui::Nested::List((*ordered, items.collect()))
                    }
                    Block::Rule => ui::Nested::Rule,
                    Block::Image { grant, alt } => ui::Nested::Image(image(grant, alt)),
                    Block::Button(control) => ui::Nested::Button(button(control)),
                    Block::Composer(control) => ui::Nested::Composer(button(control)),
                    Block::Choice { control, state } => ui::Nested::Choice(choice(control, state)),
                    Block::Tabs { .. }
                    | Block::ModalConfirm(_)
                    | Block::Table(_)
                    | Block::Card(_)
                    | Block::StatusBadge(_)
                    | Block::FilePicker(_)
                    | Block::Picture { .. } => return None,
                })
            }

            export!(Program);
        }
    };
}

/// One error set, two names for it.
#[doc(hidden)]
#[macro_export]
macro_rules! __same_error {
    ($name:ident, $from:ident, $to:ident) => {
        fn $name(error: $from) -> $to {
            match error {
                $from::Denied(why) => $to::Denied(why),
                $from::NotFound(why) => $to::NotFound(why),
                $from::Invalid(why) => $to::Invalid(why),
                $from::Unavailable(why) => $to::Unavailable(why),
                $from::Timeout(why) => $to::Timeout(why),
                $from::Conflict(why) => $to::Conflict(why),
                $from::Internal(why) => $to::Internal(why),
            }
        }
    };
}
