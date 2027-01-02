//! The one place that joins an app to the interface packages of its project.

/// Make `$app` the program Home starts. The app's project has the interface
/// packages in `wit/` and `wit-bindgen` in its `Cargo.toml`, as `elastos capsule
/// init` writes them. The built app asks for the packages it calls and no other;
/// `wit_interfaces` in its `capsule.json` names them, and Home gives it exactly
/// those. `$app` has [`App`](crate::App) and `Default`. An app whose packages lie
/// elsewhere names the folders of core, ui and modules, in this order, and of
/// messaging when it calls that.
///
/// An app that sends or receives messages says `export_app!(MyApp, messages);`
/// and has `wit/messaging-0.1` too, see [`messages`](crate::messages).
#[macro_export]
macro_rules! export_app {
    ($app:ty) => {
        $crate::export_app!(@app $app; {
            path: ["wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1", "wit/access-0.1"],
            inline: "package elastos:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; import elastos:access/proof@0.1.0; }",
            world: "elastos:app/app",
            generate_all,
        }; pass; none);
    };
    ($app:ty, messages) => {
        $crate::export_app!(@app $app; {
            path: ["wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1", "wit/access-0.1", "wit/messaging-0.1"],
            inline: "package elastos:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; import elastos:access/proof@0.1.0; import elastos:messaging/people@0.1.0; import elastos:messaging/inbox@0.1.0; }",
            world: "elastos:app/app",
            generate_all,
        }; pass; messages);
    };
    ($app:ty, $core_wit:literal, $ui_wit:literal, $modules_wit:literal) => {
        $crate::export_app!(@app $app; {
            path: [$core_wit, $ui_wit, $modules_wit],
            inline: "package elastos:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; }",
            world: "elastos:app/app",
            generate_all,
        }; none; none);
    };
    ($app:ty, $core_wit:literal, $ui_wit:literal, $modules_wit:literal, $messaging_wit:literal) => {
        $crate::export_app!(@app $app; {
            path: [$core_wit, $ui_wit, $modules_wit, $messaging_wit],
            inline: "package elastos:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; import elastos:messaging/people@0.1.0; import elastos:messaging/inbox@0.1.0; }",
            world: "elastos:app/app",
            generate_all,
        }; none; messages);
    };
    (@app $app:ty; { $($wit:tt)* }; $pass:ident; $messages:ident) => {
        type ElastosExportedApp = $app;

        mod elastos_exported_app {
            wit_bindgen::generate!({ $($wit)* });

            use std::cell::RefCell;
            use std::rc::Rc;

            use elastos::core::handles::{self, Grant};
            use elastos::core::types::BusError;
            use elastos::core::{clock, identity, providers, random, runtime};
            use elastos::modules::modules;
            use elastos::ui::ui;
            use exports::elastos::core::lifecycle::{self, Deed, Event as BusEvent, Input};
            use $crate::seen::{Rights, SmallSeen, NOT_HELD};
            use $crate::{Block, Choice, Control, Document, Event, HostError, Item, Span};

            /// Bytes asked for in one piece of a read.
            const PIECE: usize = 16 * 1024;

            struct Program;

            /// What the app holds and what it shows. The loop of events and the
            /// calls of the app both need it.
            #[derive(Default)]
            struct Kept {
                rights: Rights<Grant>,
                people: $crate::seen::People<handles::Person>,
                seen: SmallSeen,
            }

            #[derive(Default)]
            struct Home {
                kept: Rc<RefCell<Kept>>,
                screens: u64,
                /// The app's own check of its parts.
                loader: $crate::parts::Loader,
            }

            struct Incoming {
                events: wit_bindgen::StreamReader<BusEvent>,
                kept: Rc<RefCell<Kept>>,
                /// Home ends the app.
                over: bool,
            }

            impl lifecycle::Guest for Program {
                async fn run(events: wit_bindgen::StreamReader<BusEvent>) -> Result<(), BusError> {
                    let mut app = super::ElastosExportedApp::default();
                    let mut home = Home::default();
                    let kept = home.kept.clone();
                    let over = false;
                    let mut events = Incoming { events, kept, over };
                    let ended = $crate::run(&mut app, &mut home, &mut events);
                    ended.await.map_err(to_bus_error)
                }
            }

            impl Kept {
                fn input(&mut self, Input { revision, action, deed }: Input) -> Option<Event> {
                    let event = match deed {
                        Deed::Pressed => Event::Pressed(action),
                        Deed::Text(text) => Event::text_submitted(action, text),
                        Deed::TabSelected => Event::TabSelected(action),
                        Deed::Confirmed => Event::Confirmed(action),
                        Deed::Toggled(on) => Event::ToggleChanged { action, on },
                        Deed::Selected(option) => Event::SelectChanged { action, option },
                        Deed::Cancelled => Event::Cancelled(action),
                        Deed::FilePicked(file) => {
                            let grant = self.rights.keep(file.key(), file);
                            Event::FilePicked { action, grant }
                        }
                    };
                    self.seen.fits(revision, event)
                }
            }

            impl $crate::Events for Incoming {
                async fn next(&mut self) -> Option<Event> {
                    loop {
                        if self.over {
                            return None;
                        }
                        return Some(match self.events.next().await? {
                            BusEvent::StopRequested => {
                                self.over = true;
                                Event::Closed
                            }
                            BusEvent::Message(bytes) => Event::Message(bytes),
                            BusEvent::GrantRevoked(key) => {
                                Event::GrantRevoked(self.kept.borrow_mut().rights.end(key))
                            }
                            BusEvent::Opened => Event::Opened,
                            BusEvent::Closed => Event::Closed,
                            BusEvent::Input(input) => {
                                let event = self.kept.borrow_mut().input(input);
                                let Some(event) = event else { continue };
                                event
                            }
                        });
                    }
                }
            }

            /// A call with one of the app's rights: the resource, or what the
            /// right is for, the operation, and its params.
            type Asked = (Option<String>, String, Vec<u8>);

            /// Every byte of one answer, or none.
            async fn whole(
                right: Option<Rc<Grant>>,
                (resource, operation, params): Asked,
                mut read: $crate::WholeRead,
            ) -> Result<Vec<u8>, HostError> {
                let right = right.ok_or_else(|| HostError::Denied(NOT_HELD.into()))?;
                let request = providers::InvokeRequest {
                    on: &right,
                    resource: resource.unwrap_or_else(|| right.resource()),
                    operation,
                    params,
                };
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
                    let asked = handles::request(resource.into(), actions, reason.into());
                    let right = asked.await.map_err(to_host_error)?;
                    let (resource, actions) = (right.resource(), right.actions());
                    let expires_at_ms = right.expires_at_ms();
                    let id = self.kept.borrow_mut().rights.keep(right.key(), right);
                    Ok($crate::Grant {
                        id,
                        resource,
                        actions,
                        expires_at_ms,
                    })
                }

                async fn read_bytes<'a>(
                    &'a mut self,
                    grant: &'a str,
                    max_bytes: usize,
                ) -> Result<Vec<u8>, HostError> {
                    let read = $crate::WholeRead::new(max_bytes)?;
                    let right = self.kept.borrow().rights.get(grant);
                    let params = format!(r#"{{"max_bytes":{max_bytes}}}"#).into_bytes();
                    whole(right, (None, "read".into(), params), read).await
                }

                fn call(
                    &mut self,
                    call: $crate::Call,
                ) -> impl std::future::Future<Output = Result<Vec<u8>, HostError>> + 'static {
                    let right = self.kept.borrow().rights.get(&call.grant);
                    let asked = (Some(call.resource), call.operation, call.params);
                    async move { whole(right, asked, $crate::WholeRead::new($crate::ANSWER_MAX)?).await }
                }

                fn sleep(
                    &mut self,
                    ms: u64,
                ) -> impl std::future::Future<Output = ()> + 'static {
                    let until = clock::now_ms().saturating_add(ms);
                    async move { clock::sleep_until_ms(until).await }
                }

                async fn present<'a>(&'a mut self, document: &'a Document) -> Result<(), HostError> {
                    // The handles stay with the app while Home draws them.
                    let rights = self.kept.borrow().rights.clone();
                    if !document.rights().all(|word| rights.get(word).is_some()) {
                        return Err(HostError::Denied(NOT_HELD.into()));
                    }
                    let all = document.blocks().iter();
                    let blocks = all.map(|it| block(it, &rights)).collect();
                    let revision = ui::present(blocks).await.map_err(to_host_error)?;
                    self.kept.borrow_mut().seen.shown(document, revision);
                    self.screens += 1;
                    Ok(())
                }

                fn screens(&self) -> u64 {
                    self.screens
                }

                fn late(&mut self) -> Vec<Event> {
                    self.kept.borrow_mut().seen.late()
                }

                async fn run_part<'a>(
                    &'a mut self,
                    name: &'a str,
                    input: &'a [u8],
                ) -> Result<Vec<u8>, HostError> {
                    let part = self.loader.part(name, || {
                        let own = modules::inputs().map_err(to_host_error)?;
                        let files = own.dependencies.into_iter();
                        Ok::<_, HostError>($crate::parts::Brought {
                            program: own.root,
                            files: files.map(|file| (file.name, file.bytes)).collect(),
                            makers: own.trusted_creators,
                        })
                    })?;
                    let answer = modules::instantiate(name.into(), part, input.into());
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

                fn pass_holder(&self) -> String {
                    $crate::__pass!($pass holder)
                }

                async fn pass_proof<'a>(
                    &'a mut self,
                    nonce: &'a [u8],
                ) -> Result<$crate::PassProof, HostError> {
                    $crate::__pass!($pass proof nonce)
                }

                $crate::__messages!($messages);
            }

            $crate::__messages!(words $messages);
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

            fn button<'a>(control: &Control, rights: &'a Rights<Grant>) -> ui::Button<'a> {
                let Control(action, label, grant) = control;
                ui::Button {
                    action: action.clone(),
                    label: spans(label),
                    grant: grant.as_deref().map(|word| rights.held(word)),
                }
            }

            fn choice<'a>(
                control: &Control,
                state: &Choice,
                rights: &'a Rights<Grant>,
            ) -> ui::Choice<'a> {
                ui::Choice {
                    control: button(control, rights),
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

            fn image<'a>(grant: &str, alt: &str, rights: &'a Rights<Grant>) -> ui::Image<'a> {
                ui::Image {
                    grant: rights.held(grant),
                    alt: alt.into(),
                }
            }

            fn block<'a>(block: &Block, rights: &'a Rights<Grant>) -> ui::Block<'a> {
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
                                let inside = blocks.iter().filter_map(|it| nested(it, rights));
                                ui::Item::Blocks(inside.collect())
                            }
                        });
                        ui::Block::List((*ordered, items.collect()))
                    }
                    Block::Rule => ui::Block::Rule,
                    Block::Image { grant, alt } => ui::Block::Image(image(grant, alt, rights)),
                    Block::FilePicker(control) => ui::Block::FilePickerIntent(button(control, rights)),
                    Block::Picture { grant, alt } => ui::Block::MediaSurface(image(grant, alt, rights)),
                    Block::Button(control) => ui::Block::Button(button(control, rights)),
                    Block::Composer(control) => ui::Block::Composer(button(control, rights)),
                    Block::Choice { control, state } => ui::Block::Choice(choice(control, state, rights)),
                    Block::Tabs { tabs } => ui::Block::Tabs(
                        tabs.iter()
                            .map(|tab| ui::Tab {
                                label: spans(&tab.0),
                                content: spans(&tab.1),
                                selection: tab.2.clone().map(|action| ui::Control {
                                    action,
                                    grant: tab.3.as_deref().map(|word| rights.held(word)),
                                }),
                            })
                            .collect(),
                    ),
                    Block::ModalConfirm(body) => ui::Block::ModalConfirm(ui::Confirmation {
                        opener: button(&body.0, rights),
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
            fn nested<'a>(block: &Block, rights: &'a Rights<Grant>) -> Option<ui::Nested<'a>> {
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
                    Block::Image { grant, alt } => ui::Nested::Image(image(grant, alt, rights)),
                    Block::Button(control) => ui::Nested::Button(button(control, rights)),
                    Block::Composer(control) => ui::Nested::Composer(button(control, rights)),
                    Block::Choice { control, state } => ui::Nested::Choice(choice(control, state, rights)),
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

/// The proof, in an app whose project has its package. An app that names its
/// three folders sells nothing, or asks with [`export_paid_app!`](crate::export_paid_app).
#[doc(hidden)]
#[macro_export]
macro_rules! __pass {
    (none holder) => {
        String::new()
    };
    (none proof $nonce:ident) => {{
        let _ = $nonce;
        Err(HostError::Unavailable("this app sells nothing".into()))
    }};
    (pass holder) => {
        elastos::access::proof::holder()
    };
    (pass proof $nonce:ident) => {{
        use elastos::access::proof::{check, AccessError};
        let answer = check($nonce.to_vec()).await.map_err(|error| match error {
            AccessError::Denied(why) => HostError::Denied(why),
            AccessError::Invalid(why) => HostError::Invalid(why),
            AccessError::Unavailable(why) => HostError::Unavailable(why),
        })?;
        Ok($crate::PassProof {
            item_id: answer.item_id,
            holder: answer.holder,
            block: answer.block,
            session: answer.session,
            nonce: answer.nonce,
            expires_at: answer.expires_at,
            checked_at: answer.checked_at,
            signer_did: answer.signer_did,
            signature: answer.signature,
        })
    }};
}

/// The calls about people and messages, for an app that is made for them.
#[doc(hidden)]
#[macro_export]
macro_rules! __messages {
    (none) => {};
    (messages) => {
        async fn choose_person<'a>(
            &'a mut self,
            reason: &'a str,
        ) -> Result<$crate::Person, $crate::MessageError> {
            let person = elastos::messaging::people::choose(reason.into());
            let person = person.await.map_err(messages::error)?;
            Ok(messages::known(&self.kept, person))
        }

        async fn person_again<'a>(
            &'a mut self,
            conversation: &'a str,
        ) -> Result<$crate::Person, $crate::MessageError> {
            let person = elastos::messaging::people::again(conversation.into());
            let person = person.await.map_err(messages::error)?;
            Ok(messages::known(&self.kept, person))
        }

        async fn send_message<'a>(
            &'a mut self,
            conversation: &'a str,
            grant: &'a str,
            body: &'a str,
            attachments: &'a [String],
        ) -> Result<String, $crate::MessageError> {
            use elastos::messaging::{inbox, people};
            let right = messages::right(&self.kept, grant)?;
            let known = self.kept.borrow().people.get(conversation);
            let to = match known {
                Some(known) => known,
                // The app kept the word of an earlier start.
                None => {
                    let again = people::again(conversation.into()).await;
                    Rc::new(again.map_err(messages::error)?)
                }
            };
            let sent = inbox::send(&to, &right, body.into(), attachments.to_vec());
            sent.await.map_err(messages::error)
        }

        async fn message_state<'a>(
            &'a mut self,
            grant: &'a str,
            message: &'a str,
        ) -> Result<$crate::Delivery, $crate::MessageError> {
            let right = messages::right(&self.kept, grant)?;
            let state = elastos::messaging::inbox::look_up(&right, message.into());
            state.await.map(messages::delivery).map_err(messages::error)
        }

        async fn message_shown<'a>(
            &'a mut self,
            grant: &'a str,
            message: &'a str,
        ) -> Result<(), $crate::MessageError> {
            let right = messages::right(&self.kept, grant)?;
            let shown = elastos::messaging::inbox::shown(&right, message.into());
            shown.await.map_err(messages::error)
        }

        fn next_message(
            &mut self,
            grant: &str,
        ) -> impl std::future::Future<Output = Result<$crate::MessageEvent, $crate::MessageError>>
               + 'static {
            let kept = self.kept.clone();
            let right = messages::right(&kept, grant);
            async move { messages::next(kept, right?).await }
        }
    };
    (words $messages:ident) => {
        $crate::__messages!(@words $messages);
    };
    (@words none) => {};
    (@words messages) => {
        mod messages {
            use super::elastos::core::handles::{Grant, Person};
            use super::elastos::messaging::{inbox, types};
            use super::{Kept, Rc, RefCell};
            use $crate::{Delivery, Message, MessageError, MessageEvent};

            pub fn error(error: types::MessagingError) -> MessageError {
                use types::MessagingError as E;
                match error {
                    E::Unreachable(why) => MessageError::Unreachable(why),
                    E::Busy(why) => MessageError::Busy(why),
                    E::Rejected(why) => MessageError::Rejected(why),
                    E::NoCapability(why) => MessageError::NoCapability(why),
                    E::Offline(why) => MessageError::Offline(why),
                    E::Timeout(why) => MessageError::Timeout(why),
                    E::PayloadTooLarge(why) => MessageError::PayloadTooLarge(why),
                }
            }

            pub fn delivery(state: types::Delivery) -> Delivery {
                use types::Delivery as D;
                match state {
                    D::Waiting => Delivery::Waiting,
                    D::Delivered => Delivery::Delivered,
                    D::Shown => Delivery::Shown,
                    D::Failed(why) => Delivery::Failed(why),
                    D::Expired => Delivery::Expired,
                }
            }

            pub fn right(
                kept: &RefCell<Kept>,
                grant: &str,
            ) -> Result<Rc<Grant>, MessageError> {
                let right = kept.borrow().rights.get(grant);
                right.ok_or_else(|| MessageError::NoCapability($crate::seen::NOT_HELD.into()))
            }

            /// Keeps the handle, and tells the app who that is for it.
            pub fn known(kept: &RefCell<Kept>, person: Person) -> $crate::Person {
                let (conversation, name) = (person.conversation(), person.name());
                kept.borrow_mut().people.keep(conversation.clone(), person);
                $crate::Person { conversation, name }
            }

            pub async fn next(
                kept: Rc<RefCell<Kept>>,
                right: Rc<Grant>,
            ) -> Result<MessageEvent, MessageError> {
                Ok(match inbox::next_event(&right).await.map_err(error)? {
                    types::InboxEvent::Received(message) => MessageEvent::Received(Message {
                        id: message.id,
                        sender: known(&kept, message.sender),
                        body: message.body,
                        attachments: message.attachments,
                    }),
                    types::InboxEvent::Changed((id, state)) => {
                        MessageEvent::Changed(id, delivery(state))
                    }
                })
            }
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
