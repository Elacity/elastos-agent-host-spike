//! The one place that joins an app with the larger screen to the interface
//! packages of its project.

/// Make `$app` the program Home starts. The app's project has the interface
/// packages in `wit/` and `wit-bindgen` with its `bitflags` in its
/// `Cargo.toml`. Its `capsule.json` names `elastos:core@0.1` and
/// `elastos:ui@0.3`, and `elastos:modules@0.1` when the app runs a part of its
/// own. `$app` has [`App`](crate::v3::App) and `Default`.
#[macro_export]
macro_rules! export_screen_app {
    ($app:ty) => {
        type ElastosExportedScreenApp = $app;

        mod elastos_exported_screen_app {
            wit_bindgen::generate!({
                path: ["wit/core-0.1", "wit/ui-0.3", "wit/modules-0.1"],
                inline: "package elastos:app; world app { include elastos:core/core@0.1.0; include elastos:ui/app-screen@0.3.0; import elastos:modules/modules@0.1.0; }",
                world: "elastos:app/app",
                generate_all,
            });

            use std::cell::RefCell;
            use std::future::Future;
            use std::pin::Pin;
            use std::rc::Rc;
            use std::task::Poll;

            use elastos::core::handles::{self, Grant as Right};
            use elastos::core::types::BusError;
            use elastos::core::{clock, identity, providers, random, runtime};
            use elastos::modules::modules;
            use elastos::ui::{
                desk, elements, files, home, media, pictures, screen, tasks, texts, types,
            };
            use exports::elastos::core::lifecycle::{self, Event as BusEvent};
            use $crate::seen::{Rights, Seen, NOT_HELD};
            use $crate::v3::words as own;
            use $crate::v3::{Answer, Event, Grant, Refused, Reply, Why};

            /// Bytes asked for in one piece of an answer.
            const PIECE: usize = 64 * 1024;
            /// How long one question for events stays open.
            const WAIT_MS: u32 = 30_000;

            struct Program;

            /// What the app holds and what it shows. The loop of events and the
            /// calls of the app both need it.
            #[derive(Default)]
            struct Kept {
                rights: Rights<Right>,
                seen: Seen,
            }

            #[derive(Default)]
            struct Home {
                kept: Rc<RefCell<Kept>>,
                /// The app's own check of its parts.
                loader: $crate::parts::Loader,
            }

            type Later<T> = Pin<Box<dyn Future<Output = T>>>;
            type FromHome = wit_bindgen::StreamReader<BusEvent>;

            /// Home's two sources of events. A question under way is never
            /// dropped: what it brings would be lost with it.
            struct Incoming {
                lifecycle: Later<(FromHome, Option<BusEvent>)>,
                screen: Later<Result<Vec<screen::Event>, BusError>>,
                kept: Rc<RefCell<Kept>>,
            }

            fn next_of(mut events: FromHome) -> Later<(FromHome, Option<BusEvent>)> {
                Box::pin(async move {
                    let event = events.next().await;
                    (events, event)
                })
            }

            fn ask_for_events() -> Later<Result<Vec<screen::Event>, BusError>> {
                Box::pin(screen::next_events(WAIT_MS))
            }

            impl lifecycle::Guest for Program {
                async fn run(events: FromHome) -> Result<(), BusError> {
                    let mut app = super::ElastosExportedScreenApp::default();
                    let mut home = Home::default();
                    let mut events = Incoming {
                        lifecycle: next_of(events),
                        screen: ask_for_events(),
                        kept: home.kept.clone(),
                    };
                    let ended = $crate::v3::run(&mut app, &mut home, &mut events).await;
                    ended.map_err(refused_out)
                }
            }

            impl $crate::v3::Events for Incoming {
                fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
                    std::future::poll_fn(move |context| {
                        let mut heard = Vec::new();
                        while let Poll::Ready((events, event)) =
                            self.lifecycle.as_mut().poll(context)
                        {
                            match event {
                                // The person closed the app, or Home did.
                                None | Some(BusEvent::StopRequested) => return Poll::Ready(None),
                                Some(BusEvent::Message(start)) => heard.push(Event::Started(start)),
                                Some(BusEvent::GrantRevoked(key)) => {
                                    let word = self.kept.borrow_mut().rights.end(key);
                                    heard.push(Event::GrantEnded(word));
                                }
                                // The rest belongs to the smaller screen.
                                Some(_) => {}
                            }
                            self.lifecycle = next_of(events);
                        }
                        let kept = &mut *self.kept.borrow_mut();
                        // Home is asked again once the app is done with these.
                        if kept.seen.is_empty() {
                            if let Poll::Ready(events) = self.screen.as_mut().poll(context) {
                                self.screen = ask_for_events();
                                let Ok(events) = events else {
                                    return Poll::Ready(None);
                                };
                                let rights = &mut kept.rights;
                                let events = events.into_iter().map(|it| own_event(it, rights));
                                kept.seen.heard(events.collect());
                                // The next question has to be asked, not only made.
                                context.waker().wake_by_ref();
                            }
                        }
                        let (some, events) = (!kept.seen.is_empty(), kept.seen.take());
                        heard.extend(events.into_iter().map(Event::Did));
                        // What came too late is no reason to wait.
                        if heard.is_empty() && !some && wait {
                            return Poll::Pending;
                        }
                        Poll::Ready(Some(heard))
                    })
                }

                fn replaced(&self, window: u32) -> bool {
                    self.kept.borrow().seen.replaced(window)
                }

                fn follow(&self, event: &own::Event, elements: &mut Vec<own::Element>) {
                    self.kept.borrow().seen.follow(event, elements);
                }

                fn late(&mut self) -> Vec<own::Event> {
                    self.kept.borrow_mut().seen.late()
                }
            }

            /// The handles of the app for one call. They stay with it meanwhile.
            fn held(rights: &Rights<Right>, word: &str) -> Answer<Rc<Right>> {
                rights.get(word).ok_or_else(|| Refused::denied(NOT_HELD))
            }

            /// Every right that this picture, row or element shows.
            fn holds<'a>(
                rights: &Rights<Right>,
                mut pictures: impl Iterator<Item = &'a own::Picture>,
            ) -> Answer {
                let known = |picture: &own::Picture| match picture {
                    own::Picture::File(word) => rights.get(word).is_some(),
                    _ => true,
                };
                match pictures.all(known) {
                    true => Ok(()),
                    false => Err(Refused::denied(NOT_HELD)),
                }
            }

            fn in_element(element: &own::Element) -> Option<&own::Picture> {
                match &element.body {
                    own::Body::Image(image) => Some(&image.source),
                    _ => None,
                }
            }

            async fn whole(
                answer: Result<
                    (
                        providers::InvokeStatus,
                        wit_bindgen::StreamReader<u8>,
                        wit_bindgen::FutureReader<Result<(), BusError>>,
                    ),
                    BusError,
                >,
            ) -> Answer<Vec<u8>> {
                let (_, mut stream, ending) = answer.map_err(refused_in)?;
                let mut whole = Vec::new();
                loop {
                    let (result, piece) = stream.read(Vec::with_capacity(PIECE)).await;
                    whole.extend(piece);
                    match result {
                        wit_bindgen::StreamResult::Complete(_) => {}
                        wit_bindgen::StreamResult::Dropped => break,
                        wit_bindgen::StreamResult::Cancelled => {
                            return Err(Refused::unavailable("the answer was cut short"));
                        }
                    }
                }
                ending.await.map_err(refused_in)?;
                Ok(whole)
            }

            impl $crate::v3::Home for Home {
                async fn call(
                    &self,
                    call: own::Call,
                    bytes: Vec<u8>,
                ) -> Answer<(Reply, Vec<u8>)> {
                    use own::Call;
                    let rights = self.kept.borrow().rights.clone();
                    let rights = &rights;
                    let number = |answer: Result<u64, BusError>| {
                        answer.map(|number| (Reply::Number(number), Vec::new()))
                    };
                    let done = |answer: Result<(), BusError>| {
                        answer.map(|()| (Reply::Nothing, Vec::new()))
                    };
                    let part = |answer: Result<Vec<u8>, BusError>| {
                        answer.map(|bytes| (Reply::Bytes, bytes))
                    };
                    let words = |bytes: Vec<u8>| {
                        String::from_utf8(bytes)
                            .map_err(|_| BusError::Invalid("this is not text".into()))
                    };
                    let answer = match call {
                        Call::Present { window, elements } => {
                            holds(rights, elements.iter().filter_map(in_element))?;
                            let all = elements.iter().cloned().map(|it| element(it, rights));
                            let revision = screen::present(window, all.collect()).await;
                            if let Ok(revision) = &revision {
                                let seen = &mut self.kept.borrow_mut().seen;
                                seen.presented(window, &elements, *revision);
                            }
                            number(revision)
                        }
                        Call::Change { window, edits } => {
                            let changed = edits.iter().filter_map(|edit| match edit {
                                own::Edit::Put(it) | own::Edit::PutBefore(it, _) => in_element(it),
                                own::Edit::Remove(_) => None,
                            });
                            holds(rights, changed)?;
                            let all = edits.iter().cloned().map(|it| edit(it, rights));
                            let revision = screen::change(window, all.collect()).await;
                            if let Ok(revision) = &revision {
                                let seen = &mut self.kept.borrow_mut().seen;
                                seen.changed(window, edits, *revision);
                            }
                            number(revision)
                        }
                        Call::PutRows { window, part } => {
                            holds(rights, part.rows.iter().filter_map(|row| row.picture.as_ref()))?;
                            let part = screen::RowsPart {
                                id: part.id,
                                version: part.version,
                                first: part.first,
                                rows: part.rows.into_iter().map(|it| row(it, rights)).collect(),
                            };
                            done(screen::put_rows(window, part).await)
                        }
                        Call::NextEvents { wait_ms } => {
                            let events = screen::next_events(wait_ms).await;
                            events.map(|events| {
                                let rights = &mut self.kept.borrow_mut().rights;
                                let events = events.into_iter().map(|it| own_event(it, rights));
                                (Reply::Seen(events.collect()), Vec::new())
                            })
                        }
                        Call::OpenWindow { window } => {
                            let window = screen::Window {
                                title: window.title,
                                width: match window.width {
                                    own::WindowWidth::Compact => screen::WindowWidth::Compact,
                                    own::WindowWidth::Medium => screen::WindowWidth::Medium,
                                    own::WindowWidth::Wide => screen::WindowWidth::Wide,
                                },
                            };
                            number(screen::open_window(window).await.map(u64::from))
                        }
                        Call::NameWindow { window, title } => {
                            done(screen::name_window(window, title).await)
                        }
                        Call::CloseWindow { window } => done(screen::close_window(window).await),
                        Call::Focus { window, id } => done(screen::focus(window, id).await),
                        Call::ReadText { window, id, from, max } => {
                            texts::read(window, id, from, max).await.map(|part| {
                                let part = own::TextPart {
                                    revision: part.revision,
                                    total: part.total,
                                    text: part.text,
                                };
                                (Reply::Text(part), Vec::new())
                            })
                        }
                        Call::WriteText { window, id, seen, from, to } => match words(bytes) {
                            Ok(text) => {
                                number(texts::write(window, id, seen, from, to, text).await)
                            }
                            Err(why) => Err(why),
                        },
                        Call::SelectText { window, id, from, to } => {
                            done(texts::select(window, id, from, to).await)
                        }
                        Call::MarkText { window, id, seen, marks } => {
                            let mark = |mark: own::Mark| texts::Mark {
                                from: mark.from,
                                to: mark.to,
                                tone: tone(mark.tone),
                            };
                            let marks = marks.into_iter().map(mark).collect();
                            done(texts::marks(window, id, seen, marks).await)
                        }
                        Call::PutPicture { name, media_type, total, from } => {
                            done(pictures::put(name, media_type, total, from, bytes).await)
                        }
                        Call::ForgetPicture { name } => done(pictures::forget(name).await),
                        Call::ReadFile { file, from, max } => {
                            let file = held(rights, &file)?;
                            part(files::read(&file, from, max).await)
                        }
                        Call::StartSave { press, file } => {
                            let over = match &file.target {
                                own::Target::Over(word) => Some(held(rights, word)?),
                                own::Target::Library | own::Target::Device => None,
                            };
                            let file = files::NewFile {
                                name: file.name,
                                media_type: file.media_type,
                                size: file.size,
                                target: match (&over, &file.target) {
                                    (Some(right), _) => files::Target::Over(right),
                                    (None, own::Target::Device) => files::Target::Device,
                                    (None, _) => files::Target::Library,
                                },
                            };
                            number(files::start(press, file).await)
                        }
                        Call::PutSave { save, from } => done(files::put(save, from, bytes).await),
                        Call::CancelSave { save } => done(files::cancel(save).await),
                        Call::StartTask { work } => {
                            let on = match &work {
                                own::Work::Provider { grant, .. } => {
                                    Some(held(rights, grant.as_deref().unwrap_or_default())?)
                                }
                                own::Work::Service { .. } => None,
                            };
                            let work = match work {
                                own::Work::Provider { resource, operation, .. } => {
                                    tasks::Work::Provider(providers::InvokeRequest {
                                        on: on.as_ref().expect("asked for just above"),
                                        resource,
                                        operation,
                                        params: bytes,
                                    })
                                }
                                own::Work::Service { service: named, operation } => {
                                    tasks::Work::Service(home::Call {
                                        service: service(named),
                                        operation,
                                        params: bytes,
                                    })
                                }
                            };
                            number(tasks::start(work).await)
                        }
                        Call::ReadTask { task, from, max } => {
                            part(tasks::read(task, from, max).await)
                        }
                        Call::CancelTask { task } => done(tasks::cancel(task).await),
                        Call::Ask { service: named, operation } => {
                            let call = home::Call {
                                service: service(named),
                                operation,
                                params: bytes,
                            };
                            part(home::ask(call).await)
                        }
                        Call::Copy { press } => match words(bytes) {
                            Ok(text) => done(desk::copy(press, text).await),
                            Err(why) => Err(why),
                        },
                        Call::OpenApp { press, app } => {
                            done(desk::open_app(press, app, bytes).await)
                        }
                        Call::Badge { count } => done(desk::badge(count).await),
                        Call::Show { window, id, pixels, area } => {
                            let frame = media::Frame {
                                pixels: match pixels {
                                    own::Pixels::Rgba8 => media::Pixels::Rgba8,
                                    own::Pixels::Rgb565 => media::Pixels::Rgb565,
                                    own::Pixels::Jpeg => media::Pixels::Jpeg,
                                    own::Pixels::Webp => media::Pixels::Webp,
                                    own::Pixels::Png => media::Pixels::Png,
                                },
                                area: media::Area {
                                    x: area.x,
                                    y: area.y,
                                    width: area.width,
                                    height: area.height,
                                },
                                data: bytes,
                            };
                            let seen = media::show(window, id, frame).await;
                            seen.map(|seen| (Reply::Yes(seen), Vec::new()))
                        }
                        Call::Play { window, id, rate, channels } => {
                            let waits = media::play(window, id, rate, channels, bytes).await;
                            number(waits.map(u64::from))
                        }
                    };
                    answer.map_err(refused_in)
                }

                async fn allow(
                    &self,
                    resource: &str,
                    action: &str,
                    reason: &str,
                ) -> Answer<Grant> {
                    let actions = vec![action.to_owned()];
                    let asked = handles::request(resource.into(), actions, reason.into());
                    let right = asked.await.map_err(refused_in)?;
                    let resource = right.resource();
                    let id = self.kept.borrow_mut().rights.keep(right.key(), right);
                    Ok(Grant { id, resource })
                }

                fn name_of(&self, file: &str) -> Answer<String> {
                    Ok(held(&self.kept.borrow().rights, file)?.resource())
                }

                async fn invoke(
                    &self,
                    resource: &str,
                    operation: &str,
                    grant: &str,
                    params: Vec<u8>,
                ) -> Answer<Vec<u8>> {
                    let right = held(&self.kept.borrow().rights, grant)?;
                    let request = providers::InvokeRequest {
                        on: &right,
                        resource: resource.into(),
                        operation: operation.into(),
                        params,
                    };
                    whole(providers::invoke(request, None).await).await
                }

                async fn run_part(&self, name: &str, input: Vec<u8>) -> Answer<Vec<u8>> {
                    let part = self.loader.part(name, || {
                        let own = modules::inputs().map_err(refused_in)?;
                        let files = own.dependencies.into_iter();
                        Ok::<_, Refused>($crate::parts::Brought {
                            program: own.root,
                            files: files.map(|file| (file.name, file.bytes)).collect(),
                            makers: own.trusted_creators,
                        })
                    })?;
                    let answer = modules::instantiate(name.into(), part, input);
                    answer.await.map_err(refused_in)
                }

                async fn sleep(&self, milliseconds: u64) {
                    clock::sleep_until_ms(clock::now_ms().saturating_add(milliseconds)).await;
                }

                fn now(&self) -> u64 {
                    clock::now_ms()
                }

                fn random(&self, bytes: u32) -> Vec<u8> {
                    random::fill(bytes)
                }

                fn identity(&self) -> $crate::IdentityContext {
                    let who = identity::context();
                    $crate::IdentityContext {
                        principal: who.principal,
                        principal_did: who.principal_did,
                        capsule: who.capsule,
                        session: who.session,
                        device: who.device,
                    }
                }

                fn info(&self) -> $crate::RuntimeInfo {
                    let info = runtime::info();
                    $crate::RuntimeInfo {
                        abi: info.abi,
                        runtime_version: info.runtime_version,
                        capsule_cid: info.capsule_cid,
                    }
                }
            }

            fn refused_in(error: BusError) -> Refused {
                let (why, said) = match error {
                    BusError::Denied(said) => (Why::Denied, said),
                    BusError::NotFound(said) => (Why::NotFound, said),
                    BusError::Invalid(said) => (Why::Invalid, said),
                    BusError::Unavailable(said) => (Why::Unavailable, said),
                    BusError::Timeout(said) => (Why::Timeout, said),
                    BusError::Conflict(said) => (Why::Conflict, said),
                    BusError::Internal(said) => (Why::Internal, said),
                };
                Refused::new(why, said)
            }

            fn refused_out(refused: Refused) -> BusError {
                match refused.why {
                    Why::Denied => BusError::Denied(refused.said),
                    Why::NotFound => BusError::NotFound(refused.said),
                    Why::Invalid => BusError::Invalid(refused.said),
                    Why::Unavailable => BusError::Unavailable(refused.said),
                    Why::Timeout => BusError::Timeout(refused.said),
                    Why::Conflict => BusError::Conflict(refused.said),
                    Why::Internal => BusError::Internal(refused.said),
                }
            }

            fn service(service: own::Service) -> home::Service {
                match service {
                    own::Service::Contacts => home::Service::Contacts,
                    own::Service::Profile => home::Service::Profile,
                    own::Service::Inbox => home::Service::Inbox,
                    own::Service::Library => home::Service::Library,
                    own::Service::Catalog => home::Service::Catalog,
                    own::Service::Assistant => home::Service::Assistant,
                    own::Service::Settings => home::Service::Settings,
                    own::Service::Wallet => home::Service::Wallet,
                    own::Service::Browser => home::Service::Browser,
                }
            }

            fn tone(tone: own::Tone) -> types::Tone {
                match tone {
                    own::Tone::Neutral => types::Tone::Neutral,
                    own::Tone::Accent => types::Tone::Accent,
                    own::Tone::Good => types::Tone::Good,
                    own::Tone::Warning => types::Tone::Warning,
                    own::Tone::Bad => types::Tone::Bad,
                }
            }

            fn span(span: own::Span) -> types::Span {
                types::Span {
                    text: span.text,
                    style: types::Style::from_bits_truncate(span.style.0),
                    link: span.link,
                    when: span.when.map(|moment| types::Moment {
                        at_ms: moment.at_ms,
                        look: match moment.look {
                            own::MomentLook::Day => types::MomentLook::Day,
                            own::MomentLook::Clock => types::MomentLook::Clock,
                            own::MomentLook::DayAndClock => types::MomentLook::DayAndClock,
                            own::MomentLook::Ago => types::MomentLook::Ago,
                        },
                    }),
                }
            }

            fn spans(spans: Vec<own::Span>) -> Vec<types::Span> {
                spans.into_iter().map(span).collect()
            }

            fn picture<'a>(picture: own::Picture, rights: &'a Rights<Right>) -> types::Picture<'a> {
                match picture {
                    own::Picture::File(word) => types::Picture::File(rights.held(&word)),
                    own::Picture::Own(name) => types::Picture::Own(name),
                    own::Picture::Home(name) => types::Picture::Home(name),
                }
            }

            fn badge(badge: own::Badge) -> types::Badge {
                types::Badge {
                    label: badge.label,
                    tone: tone(badge.tone),
                }
            }

            fn drops(drops: own::Drops) -> elements::Drops {
                elements::Drops::from_bits_truncate(drops.0)
            }

            fn row<'a>(row: own::Row, rights: &'a Rights<Right>) -> screen::Row<'a> {
                let button = |button: own::RowButton| screen::RowButton {
                    id: button.id,
                    label: button.label,
                    icon: button.icon,
                };
                screen::Row {
                    key: row.key,
                    cells: row.cells.into_iter().map(spans).collect(),
                    picture: row.picture.map(|it| picture(it, rights)),
                    picture_alt: row.picture_alt,
                    icon: row.icon,
                    badges: row.badges.into_iter().map(badge).collect(),
                    buttons: row.buttons.into_iter().map(button).collect(),
                    own: row.own,
                    level: row.level,
                    unfolded: row.unfolded,
                    enabled: row.enabled,
                }
            }

            fn rows(rows: own::Rows) -> elements::Rows {
                let column = |column: own::Column| elements::Column {
                    key: column.key,
                    label: column.label,
                    width: match column.width {
                        own::ColumnWidth::Narrow => elements::ColumnWidth::Narrow,
                        own::ColumnWidth::Medium => elements::ColumnWidth::Medium,
                        own::ColumnWidth::Wide => elements::ColumnWidth::Wide,
                    },
                    sorts: column.sorts,
                    at_end: column.at_end,
                    on_phone: column.on_phone,
                };
                elements::Rows {
                    label: rows.label,
                    look: match rows.look {
                        own::RowsLook::List => elements::RowsLook::List,
                        own::RowsLook::Table => elements::RowsLook::Table,
                        own::RowsLook::Tiles => elements::RowsLook::Tiles,
                        own::RowsLook::Messages => elements::RowsLook::Messages,
                    },
                    columns: rows.columns.into_iter().map(column).collect(),
                    version: rows.version,
                    total: rows.total,
                    choose: match rows.choose {
                        own::Choose::None => elements::Choose::None,
                        own::Choose::One => elements::Choose::One,
                        own::Choose::Many => elements::Choose::Many,
                    },
                    chosen: rows.chosen,
                    sort: rows.sort.map(|sort| elements::Sort {
                        column: sort.column,
                        down: sort.down,
                    }),
                    opens: rows.opens,
                    drags: rows.drags,
                    accepts: drops(rows.accepts),
                    menu: rows.menu,
                    empty: rows.empty,
                    show: rows.show,
                }
            }

            fn choice(choice: own::Choice) -> elements::Choice {
                let option = |option: own::OptionRow| elements::OptionRow {
                    key: option.key,
                    label: option.label,
                    detail: option.detail,
                    icon: option.icon,
                };
                elements::Choice {
                    label: choice.label,
                    look: match choice.look {
                        own::ChoiceLook::Menu => elements::ChoiceLook::Menu,
                        own::ChoiceLook::Radio => elements::ChoiceLook::Radio,
                        own::ChoiceLook::Segments => elements::ChoiceLook::Segments,
                    },
                    options: choice.options.into_iter().map(option).collect(),
                    chosen: choice.chosen,
                    many: choice.many,
                    enabled: choice.enabled,
                }
            }

            fn field(field: own::Field) -> elements::Field {
                elements::Field {
                    label: field.label,
                    kind: match field.kind {
                        own::FieldKind::Line => elements::FieldKind::Line,
                        own::FieldKind::Lines => elements::FieldKind::Lines,
                        own::FieldKind::Search => elements::FieldKind::Search,
                        own::FieldKind::Number => elements::FieldKind::Number,
                        own::FieldKind::Date => elements::FieldKind::Date,
                        own::FieldKind::Email => elements::FieldKind::Email,
                        own::FieldKind::WebAddress => elements::FieldKind::WebAddress,
                    },
                    value: field.value,
                    hint: field.hint,
                    max_bytes: field.max_bytes,
                    enabled: field.enabled,
                    required: field.required,
                    problem: field.problem,
                    tells: match field.tells {
                        own::Tells::OnSend => elements::Tells::OnSend,
                        own::Tells::WhileTyping => elements::Tells::WhileTyping,
                    },
                }
            }

            fn menu(menu: own::Menu) -> elements::Menu {
                let item = |item: own::MenuItem| elements::MenuItem {
                    id: item.id,
                    label: item.label,
                    icon: item.icon,
                    enabled: item.enabled,
                    checked: item.checked,
                    danger: item.danger,
                    copies: item.copies,
                    menu: item.menu,
                };
                elements::Menu {
                    label: menu.label,
                    items: menu.items.into_iter().map(item).collect(),
                }
            }

            fn body<'a>(body: own::Body, rights: &'a Rights<Right>) -> elements::Body<'a> {
                use elements::Body;
                use own::Body as Said;
                match body {
                    Said::Group(group) => Body::Group(elements::Group {
                        label: group.label,
                        arrangement: match group.arrangement {
                            own::Arrangement::Column => elements::Arrangement::Column,
                            own::Arrangement::Row => elements::Arrangement::Row,
                            own::Arrangement::Grid => elements::Arrangement::Grid,
                            own::Arrangement::Toolbar => elements::Arrangement::Toolbar,
                            own::Arrangement::Card => elements::Arrangement::Card,
                            own::Arrangement::Section => elements::Arrangement::Section,
                            own::Arrangement::Bullets => elements::Arrangement::Bullets,
                            own::Arrangement::Numbers => elements::Arrangement::Numbers,
                        },
                        accepts: drops(group.accepts),
                        scrolls: group.scrolls,
                    }),
                    Said::Split(split) => Body::Split(elements::Split {
                        side_label: split.side_label,
                        main_label: split.main_label,
                        main_shown: split.main_shown,
                    }),
                    Said::Form(form) => Body::Form(elements::Form {
                        label: form.label,
                        send_label: form.send_label,
                        enabled: form.enabled,
                    }),
                    Said::Text(text) => Body::Text(elements::Text {
                        role: match text.role {
                            own::TextRole::Heading(level) => elements::TextRole::Heading(level),
                            own::TextRole::Paragraph => elements::TextRole::Paragraph,
                            own::TextRole::Code => elements::TextRole::Code,
                            own::TextRole::Quote => elements::TextRole::Quote,
                            own::TextRole::Caption => elements::TextRole::Caption,
                        },
                        spans: spans(text.spans),
                    }),
                    Said::Image(image) => Body::Image(elements::Image {
                        source: picture(image.source, rights),
                        alt: image.alt,
                        size: match image.size {
                            own::Size::Small => elements::Size::Small,
                            own::Size::Medium => elements::Size::Medium,
                            own::Size::Large => elements::Size::Large,
                            own::Size::Full => elements::Size::Full,
                        },
                    }),
                    Said::Badge(it) => Body::Badge(badge(it)),
                    Said::Rule => Body::Rule,
                    Said::Button(button) => Body::Button(elements::Button {
                        label: button.label,
                        icon: button.icon,
                        look: match button.look {
                            own::Look::Plain => elements::Look::Plain,
                            own::Look::Primary => elements::Look::Primary,
                            own::Look::Quiet => elements::Look::Quiet,
                            own::Look::Danger => elements::Look::Danger,
                        },
                        enabled: button.enabled,
                        menu: button.menu,
                        copies: button.copies,
                        badge: button.badge.map(badge),
                    }),
                    Said::Toggle(toggle) => Body::Toggle(elements::Toggle {
                        label: toggle.label,
                        on: toggle.on,
                        enabled: toggle.enabled,
                    }),
                    Said::Choice(it) => Body::Choice(choice(it)),
                    Said::Field(it) => Body::Field(field(it)),
                    Said::Editor(editor) => Body::Editor(elements::Editor {
                        label: editor.label,
                        read_only: editor.read_only,
                        wraps: editor.wraps,
                        fixed_width: editor.fixed_width,
                    }),
                    Said::Slider(slider) => Body::Slider(elements::Slider {
                        label: slider.label,
                        value: slider.value,
                        least: slider.least,
                        most: slider.most,
                        step: slider.step,
                        enabled: slider.enabled,
                    }),
                    Said::Tabs(tabs) => Body::Tabs(elements::Tabs {
                        label: tabs.label,
                        chosen: tabs.chosen,
                    }),
                    Said::Page(page) => Body::Page(elements::Page {
                        label: page.label,
                        icon: page.icon,
                        badge: page.badge.map(badge),
                    }),
                    Said::Menu(it) => Body::Menu(menu(it)),
                    Said::Dialog(dialog) => Body::Dialog(elements::Dialog {
                        title: dialog.title,
                        confirm: dialog.confirm,
                        cancel: dialog.cancel,
                        danger: dialog.danger,
                        enabled: dialog.enabled,
                    }),
                    Said::Rows(it) => Body::Rows(rows(it)),
                    Said::Progress(progress) => Body::Progress(elements::Progress {
                        label: progress.label,
                        done: progress.done,
                        of: progress.of,
                        cancel: progress.cancel,
                    }),
                    Said::Status(status) => Body::Status(elements::Status {
                        text: status.text,
                        tone: tone(status.tone),
                    }),
                    Said::FileButton(button) => Body::FileButton(elements::FileButton {
                        label: button.label,
                        icon: button.icon,
                        pick: match button.pick {
                            own::Pick::OneFile => elements::Pick::OneFile,
                            own::Pick::ManyFiles => elements::Pick::ManyFiles,
                        },
                        accepts: button.accepts,
                        may_change: button.may_change,
                        enabled: button.enabled,
                    }),
                    Said::Surface(surface) => Body::Surface(elements::Surface {
                        label: surface.label,
                        width: surface.width,
                        height: surface.height,
                        inputs: elements::Inputs::from_bits_truncate(surface.inputs.0),
                        sound: surface.sound,
                        shows: surface.shows,
                    }),
                }
            }

            fn element<'a>(element: own::Element, rights: &'a Rights<Right>) -> elements::Element<'a> {
                elements::Element {
                    id: element.id,
                    parent: element.parent,
                    shown_on: match element.shown_on {
                        own::ShownOn::EveryWidth => elements::ShownOn::EveryWidth,
                        own::ShownOn::WideOnly => elements::ShownOn::WideOnly,
                        own::ShownOn::PhoneOnly => elements::ShownOn::PhoneOnly,
                    },
                    body: body(element.body, rights),
                }
            }

            fn edit<'a>(edit: own::Edit, rights: &'a Rights<Right>) -> screen::Edit<'a> {
                match edit {
                    own::Edit::Put(it) => screen::Edit::Put(element(it, rights)),
                    own::Edit::PutBefore(it, next) => {
                        screen::Edit::PutBefore((element(it, rights), next))
                    }
                    own::Edit::Remove(id) => screen::Edit::Remove(id),
                }
            }

            fn file(file: types::File, rights: &mut Rights<Right>) -> own::FileRef {
                own::FileRef {
                    grant: rights.keep(file.grant.key(), file.grant),
                    name: file.name,
                    size: file.size,
                    media_type: file.media_type,
                    may_change: file.may_change,
                }
            }

            fn file_list(files: Vec<types::File>, rights: &mut Rights<Right>) -> Vec<own::FileRef> {
                files.into_iter().map(|it| file(it, rights)).collect()
            }

            fn form_value(sent: screen::FormValue) -> own::FormValue {
                own::FormValue {
                    id: sent.id,
                    value: match sent.value {
                        screen::Value::Text(text) => own::Value::Text(text),
                        screen::Value::On(on) => own::Value::On(on),
                        screen::Value::Chosen(keys) => own::Value::Chosen(keys),
                        screen::Value::Number(number) => own::Value::Number(number),
                    },
                }
            }

            fn happening(what: screen::Happening, rights: &mut Rights<Right>) -> own::Happening {
                use own::Happening;
                use screen::Happening as Did;
                match what {
                    Did::Pressed(id) => Happening::Pressed(id),
                    Did::RowPressed((id, key, item)) => Happening::RowPressed(id, key, item),
                    Did::RowOpened((id, key)) => Happening::RowOpened(id, key),
                    Did::RowUnfolded((id, key, open)) => Happening::RowUnfolded(id, key, open),
                    Did::RowsChosen((id, keys)) => Happening::RowsChosen(id, keys),
                    Did::Sorted((id, column, down)) => Happening::Sorted(id, column, down),
                    Did::Toggled((id, on)) => Happening::Toggled(id, on),
                    Did::Chosen((id, keys)) => Happening::Chosen(id, keys),
                    Did::Typed((id, text)) => Happening::Typed(id, text),
                    Did::Slid((id, value)) => Happening::Slid(id, value),
                    Did::FormSent((id, values)) => {
                        Happening::FormSent(id, values.into_iter().map(form_value).collect())
                    }
                    Did::PageShown((id, page)) => Happening::PageShown(id, page),
                    Did::Confirmed(id) => Happening::Confirmed(id),
                    Did::Left(id) => Happening::Left(id),
                    Did::Edited((id, revision)) => Happening::Edited(id, revision),
                    Did::Selected((id, from, to)) => Happening::Selected(id, from, to),
                    Did::DroppedOn((id, row, dropped)) => {
                        let dropped = match dropped {
                            screen::Dropped::Rows((from, keys)) => own::Dropped::Rows(from, keys),
                            screen::Dropped::Files(files) => own::Dropped::Files(file_list(files, rights)),
                        };
                        Happening::DroppedOn(id, row, dropped)
                    }
                    Did::FilesChosen((id, files)) => Happening::FilesChosen(id, file_list(files, rights)),
                    Did::FilesRefused((id, why)) => Happening::FilesRefused(id, why),
                    Did::Key((id, key)) => {
                        let key = own::KeyPress {
                            code: key.code,
                            text: key.text,
                            down: key.down,
                            repeated: key.repeated,
                        };
                        Happening::Key(id, key)
                    }
                    Did::Pointer((id, pointer)) => {
                        let pointer = own::Pointer {
                            kind: match pointer.kind {
                                screen::PointerKind::Move => own::PointerKind::Move,
                                screen::PointerKind::Down => own::PointerKind::Down,
                                screen::PointerKind::Up => own::PointerKind::Up,
                                screen::PointerKind::Wheel => own::PointerKind::Wheel,
                                screen::PointerKind::Leave => own::PointerKind::Leave,
                            },
                            x: pointer.x,
                            y: pointer.y,
                            buttons: pointer.buttons,
                            wheel_x: pointer.wheel_x,
                            wheel_y: pointer.wheel_y,
                        };
                        Happening::Pointer(id, pointer)
                    }
                    Did::Pad((id, pad)) => {
                        let pad = own::Pad {
                            buttons: pad.buttons,
                            left_x: pad.left_x,
                            left_y: pad.left_y,
                            right_x: pad.right_x,
                            right_y: pad.right_y,
                        };
                        Happening::Pad(id, pad)
                    }
                    Did::RowsWanted((id, version, first, count)) => {
                        Happening::RowsWanted(id, version, first, count)
                    }
                    Did::WindowShown(width) => Happening::WindowShown(match width {
                        screen::WindowWidth::Compact => own::WindowWidth::Compact,
                        screen::WindowWidth::Medium => own::WindowWidth::Medium,
                        screen::WindowWidth::Wide => own::WindowWidth::Wide,
                    }),
                    Did::WindowHidden => Happening::WindowHidden,
                    Did::WindowClosed => Happening::WindowClosed,
                    Did::SurfaceActive((id, active)) => Happening::SurfaceActive(id, active),
                    Did::Moved((number, done, of)) => Happening::Moved(number, done, of),
                    Did::Ended((number, ending)) => {
                        let ending = match ending {
                            screen::Ending::Done(size) => own::Ending::Done(size),
                            screen::Ending::Failed(why) => own::Ending::Failed(refused_in(why)),
                            screen::Ending::Cancelled => own::Ending::Cancelled,
                        };
                        Happening::Ended(number, ending)
                    }
                    Did::ServiceChanged(name) => Happening::ServiceChanged(name),
                }
            }

            /// The event, and the screen that the person had in front of them.
            fn own_event(event: screen::Event, rights: &mut Rights<Right>) -> (u64, own::Event) {
                let own = own::Event {
                    window: event.window,
                    press: event.press,
                    what: happening(event.what, rights),
                };
                (event.revision, own)
            }

            export!(Program);
        }
    };
}
