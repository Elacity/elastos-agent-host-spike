//! Each call of `elastos:ui@0.3` as one message to Home, for both forms of an
//! app: `larger.rs` and `handles.rs` write this text out beside their own
//! bindings. They bring `Right`, `Names`, `name`, `given`, `plain` and `event`.

macro_rules! larger_calls {
    () => {
        async fn ask(
            access: &Access,
            call: own::Call,
            bytes: Vec<u8>,
        ) -> V2Result<(own::Reply, Vec<u8>)> {
            let port = access.with(|mut access| access.get().port.clone());
            // Only a test build runs an app in Home's own process.
            #[cfg(any(test, feature = "test-hooks"))]
            if port.is_none() {
                let screen = access.with(|mut access| {
                    let state = access.get();
                    state.screen.clone().filter(|_| !state.sealed)
                });
                if let Some(screen) = screen {
                    return crate::providers::component::app_bus::screen_here(&screen, call, bytes)
                        .await;
                }
            }
            let port = port.ok_or_else(|| {
                BusError::Unavailable("this app has no Home, so it has no screen".into())
            })?;
            port.screen(access, call, bytes).await
        }

        fn unexpected<T>() -> V2Result<T> {
            Err(BusError::Internal("Home gave an unexpected answer".into()))
        }

        async fn done(access: &Access, call: own::Call, bytes: Vec<u8>) -> V2Result<()> {
            ask(access, call, bytes).await.map(drop)
        }

        async fn number(access: &Access, call: own::Call, bytes: Vec<u8>) -> V2Result<u64> {
            match ask(access, call, bytes).await? {
                (own::Reply::Number(number), _) => Ok(number),
                _ => unexpected(),
            }
        }

        async fn part(access: &Access, call: own::Call) -> V2Result<Vec<u8>> {
            match ask(access, call, Vec::new()).await? {
                (own::Reply::Bytes, bytes) => Ok(bytes),
                _ => unexpected(),
            }
        }

        impl types::Host for ComponentState {}
        impl elements::Host for ComponentState {}
        impl screen::Host for ComponentState {}
        impl texts::Host for ComponentState {}
        impl pictures::Host for ComponentState {}
        impl files::Host for ComponentState {}
        impl tasks::Host for ComponentState {}
        impl home::Host for ComponentState {}
        impl desk::Host for ComponentState {}
        impl media::Host for ComponentState {}

        impl screen::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn present(
                access: &Access,
                window: u32,
                elements: Vec<elements::Element>,
            ) -> V2Result<u64> {
                let elements = access.with(|mut access| {
                    let names: &Names = access.get().names();
                    let each = elements.into_iter();
                    each.map(|it| element(it, names)).collect()
                });
                number(access, own::Call::Present { window, elements }, Vec::new()).await
            }

            async fn change(
                access: &Access,
                window: u32,
                edits: Vec<screen::Edit>,
            ) -> V2Result<u64> {
                let edits = access.with(|mut access| {
                    let names: &Names = access.get().names();
                    let edit = |edit| match edit {
                        screen::Edit::Put(it) => own::Edit::Put(element(it, names)),
                        screen::Edit::PutBefore((it, before)) => {
                            own::Edit::PutBefore(element(it, names), before)
                        }
                        screen::Edit::Remove(id) => own::Edit::Remove(id),
                    };
                    edits.into_iter().map(edit).collect()
                });
                number(access, own::Call::Change { window, edits }, Vec::new()).await
            }

            async fn put_rows(
                access: &Access,
                window: u32,
                part: screen::RowsPart,
            ) -> V2Result<()> {
                let rows = access.with(|mut access| {
                    let names: &Names = access.get().names();
                    part.rows.into_iter().map(|it| row(it, names)).collect()
                });
                let part = own::RowsPart {
                    id: part.id,
                    version: part.version,
                    first: part.first,
                    rows,
                };
                done(access, own::Call::PutRows { window, part }, Vec::new()).await
            }

            async fn next_events(access: &Access, wait_ms: u32) -> V2Result<Vec<screen::Event>> {
                match ask(access, own::Call::NextEvents { wait_ms }, Vec::new()).await? {
                    (own::Reply::Seen(events), _) => Ok(access.with(|mut access| {
                        let state = access.get();
                        let each = events.into_iter();
                        each.map(|(seen, it)| event(seen, it, state)).collect()
                    })),
                    _ => unexpected(),
                }
            }

            async fn open_window(access: &Access, window: screen::Window) -> V2Result<u32> {
                let window = own::WindowSpec {
                    title: window.title,
                    width: width_in(window.width),
                };
                let id = number(access, own::Call::OpenWindow { window }, Vec::new()).await?;
                u32::try_from(id).or_else(|_| unexpected())
            }

            async fn name_window(access: &Access, window: u32, title: String) -> V2Result<()> {
                done(access, own::Call::NameWindow { window, title }, Vec::new()).await
            }

            async fn close_window(access: &Access, window: u32) -> V2Result<()> {
                done(access, own::Call::CloseWindow { window }, Vec::new()).await
            }

            async fn focus(access: &Access, window: u32, id: String) -> V2Result<()> {
                done(access, own::Call::Focus { window, id }, Vec::new()).await
            }
        }

        impl texts::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn read(
                access: &Access,
                window: u32,
                id: String,
                from: u32,
                max: u32,
            ) -> V2Result<texts::Part> {
                let call = own::Call::ReadText {
                    window,
                    id,
                    from,
                    max,
                };
                match ask(access, call, Vec::new()).await? {
                    (own::Reply::Text(part), _) => Ok(texts::Part {
                        revision: part.revision,
                        total: part.total,
                        text: part.text,
                    }),
                    _ => unexpected(),
                }
            }

            async fn write(
                access: &Access,
                window: u32,
                id: String,
                seen: u64,
                from: u32,
                to: u32,
                text: String,
            ) -> V2Result<u64> {
                let call = own::Call::WriteText {
                    window,
                    id,
                    seen,
                    from,
                    to,
                };
                number(access, call, text.into_bytes()).await
            }

            async fn select(
                access: &Access,
                window: u32,
                id: String,
                from: u32,
                to: u32,
            ) -> V2Result<()> {
                let call = own::Call::SelectText {
                    window,
                    id,
                    from,
                    to,
                };
                done(access, call, Vec::new()).await
            }

            async fn marks(
                access: &Access,
                window: u32,
                id: String,
                seen: u64,
                marks: Vec<texts::Mark>,
            ) -> V2Result<()> {
                let mark = |mark: texts::Mark| own::Mark {
                    from: mark.from,
                    to: mark.to,
                    tone: tone(mark.tone),
                };
                let call = own::Call::MarkText {
                    window,
                    id,
                    seen,
                    marks: marks.into_iter().map(mark).collect(),
                };
                done(access, call, Vec::new()).await
            }
        }

        impl pictures::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn put(
                access: &Access,
                name: String,
                media_type: String,
                total: u32,
                from: u32,
                part: Vec<u8>,
            ) -> V2Result<()> {
                let call = own::Call::PutPicture {
                    name,
                    media_type,
                    total,
                    from,
                };
                done(access, call, part).await
            }

            async fn forget(access: &Access, name: String) -> V2Result<()> {
                done(access, own::Call::ForgetPicture { name }, Vec::new()).await
            }
        }

        impl files::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn read(access: &Access, file: Right, from: u64, max: u32) -> V2Result<Vec<u8>> {
                let file = name(access, file);
                part(access, own::Call::ReadFile { file, from, max }).await
            }

            async fn start(
                access: &Access,
                press: Option<u64>,
                file: files::NewFile,
            ) -> V2Result<u64> {
                let file = own::NewFile {
                    name: file.name,
                    media_type: file.media_type,
                    size: file.size,
                    target: match file.target {
                        files::Target::Library => own::Target::Library,
                        files::Target::Device => own::Target::Device,
                        files::Target::Over(grant) => own::Target::Over(name(access, grant)),
                    },
                };
                number(access, own::Call::StartSave { press, file }, Vec::new()).await
            }

            async fn put(access: &Access, save: u64, from: u64, part: Vec<u8>) -> V2Result<()> {
                done(access, own::Call::PutSave { save, from }, part).await
            }

            async fn cancel(access: &Access, save: u64) -> V2Result<()> {
                done(access, own::Call::CancelSave { save }, Vec::new()).await
            }
        }

        impl tasks::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn start(access: &Access, work: tasks::Work) -> V2Result<u64> {
                let (work, params) = match work {
                    tasks::Work::Provider(request) => {
                        let (request, params) = plain(access, request);
                        let work = own::Work::Provider {
                            resource: request.resource,
                            operation: request.operation,
                            grant: request.grant,
                        };
                        (work, params)
                    }
                    tasks::Work::Service(call) => {
                        let work = own::Work::Service {
                            service: service(call.service),
                            operation: call.operation,
                        };
                        (work, call.params)
                    }
                };
                number(access, own::Call::StartTask { work }, params).await
            }

            async fn read(access: &Access, task: u64, from: u64, max: u32) -> V2Result<Vec<u8>> {
                part(access, own::Call::ReadTask { task, from, max }).await
            }

            async fn cancel(access: &Access, task: u64) -> V2Result<()> {
                done(access, own::Call::CancelTask { task }, Vec::new()).await
            }
        }

        impl home::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn ask(access: &Access, call: home::Call) -> V2Result<Vec<u8>> {
                let asked = own::Call::Ask {
                    service: service(call.service),
                    operation: call.operation,
                };
                match ask(access, asked, call.params).await? {
                    (own::Reply::Bytes, answer) => Ok(answer),
                    _ => unexpected(),
                }
            }
        }

        impl desk::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn copy(access: &Access, press: u64, text: String) -> V2Result<()> {
                done(access, own::Call::Copy { press }, text.into_bytes()).await
            }

            async fn open_app(
                access: &Access,
                press: u64,
                app: String,
                start: Vec<u8>,
            ) -> V2Result<()> {
                done(access, own::Call::OpenApp { press, app }, start).await
            }

            async fn badge(access: &Access, count: u32) -> V2Result<()> {
                done(access, own::Call::Badge { count }, Vec::new()).await
            }
        }

        impl media::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn show(
                access: &Access,
                window: u32,
                id: String,
                frame: media::Frame,
            ) -> V2Result<bool> {
                let call = own::Call::Show {
                    window,
                    id,
                    pixels: match frame.pixels {
                        media::Pixels::Rgba8 => own::Pixels::Rgba8,
                        media::Pixels::Rgb565 => own::Pixels::Rgb565,
                        media::Pixels::Jpeg => own::Pixels::Jpeg,
                        media::Pixels::Webp => own::Pixels::Webp,
                        media::Pixels::Png => own::Pixels::Png,
                    },
                    area: own::Area {
                        x: frame.area.x,
                        y: frame.area.y,
                        width: frame.area.width,
                        height: frame.area.height,
                    },
                };
                match ask(access, call, frame.data).await? {
                    (own::Reply::Yes(seen), _) => Ok(seen),
                    _ => unexpected(),
                }
            }

            async fn play(
                access: &Access,
                window: u32,
                id: String,
                rate: u32,
                channels: u8,
                samples: Vec<u8>,
            ) -> V2Result<u32> {
                let call = own::Call::Play {
                    window,
                    id,
                    rate,
                    channels,
                };
                let waits = number(access, call, samples).await?;
                u32::try_from(waits).or_else(|_| unexpected())
            }
        }

        // -- from the app ------------------------------------------------------------

        fn tone(tone: types::Tone) -> own::Tone {
            match tone {
                types::Tone::Neutral => own::Tone::Neutral,
                types::Tone::Accent => own::Tone::Accent,
                types::Tone::Good => own::Tone::Good,
                types::Tone::Warning => own::Tone::Warning,
                types::Tone::Bad => own::Tone::Bad,
            }
        }

        fn span(span: types::Span) -> own::Span {
            let mut style = own::Style::default();
            for (flag, known) in [
                (types::Style::STRONG, own::Style::STRONG),
                (types::Style::EMPHASIS, own::Style::EMPHASIS),
                (types::Style::CODE, own::Style::CODE),
                (types::Style::STRIKE, own::Style::STRIKE),
                (types::Style::QUIET, own::Style::QUIET),
            ] {
                style = style.with(known, span.style.contains(flag));
            }
            own::Span {
                text: span.text,
                style,
                link: span.link,
                when: span.when.map(|moment| own::Moment {
                    at_ms: moment.at_ms,
                    look: match moment.look {
                        types::MomentLook::Day => own::MomentLook::Day,
                        types::MomentLook::Clock => own::MomentLook::Clock,
                        types::MomentLook::DayAndClock => own::MomentLook::DayAndClock,
                        types::MomentLook::Ago => own::MomentLook::Ago,
                    },
                }),
            }
        }

        fn spans(spans: Vec<types::Span>) -> Vec<own::Span> {
            spans.into_iter().map(span).collect()
        }

        fn picture(picture: types::Picture, names: &Names) -> own::Picture {
            match picture {
                types::Picture::File(grant) => own::Picture::File(names.name(grant)),
                types::Picture::Own(name) => own::Picture::Own(name),
                types::Picture::Home(name) => own::Picture::Home(name),
            }
        }

        fn badge(badge: types::Badge) -> own::Badge {
            own::Badge {
                label: badge.label,
                tone: tone(badge.tone),
            }
        }

        fn drops(drops: elements::Drops) -> own::Drops {
            own::Drops::default()
                .with(own::Drops::ROWS, drops.contains(elements::Drops::ROWS))
                .with(own::Drops::FILES, drops.contains(elements::Drops::FILES))
        }

        fn width_in(width: screen::WindowWidth) -> own::WindowWidth {
            match width {
                screen::WindowWidth::Compact => own::WindowWidth::Compact,
                screen::WindowWidth::Medium => own::WindowWidth::Medium,
                screen::WindowWidth::Wide => own::WindowWidth::Wide,
            }
        }

        fn service(service: home::Service) -> own::Service {
            match service {
                home::Service::Contacts => own::Service::Contacts,
                home::Service::Profile => own::Service::Profile,
                home::Service::Inbox => own::Service::Inbox,
                home::Service::Library => own::Service::Library,
                home::Service::Catalog => own::Service::Catalog,
                home::Service::Assistant => own::Service::Assistant,
                home::Service::Settings => own::Service::Settings,
                home::Service::Wallet => own::Service::Wallet,
                home::Service::Browser => own::Service::Browser,
            }
        }

        fn row(row: screen::Row, names: &Names) -> own::Row {
            let button = |button: screen::RowButton| own::RowButton {
                id: button.id,
                label: button.label,
                icon: button.icon,
            };
            own::Row {
                key: row.key,
                cells: row.cells.into_iter().map(spans).collect(),
                picture: row.picture.map(|it| picture(it, names)),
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

        fn rows(rows: elements::Rows) -> own::Rows {
            let column = |column: elements::Column| own::Column {
                key: column.key,
                label: column.label,
                width: match column.width {
                    elements::ColumnWidth::Narrow => own::ColumnWidth::Narrow,
                    elements::ColumnWidth::Medium => own::ColumnWidth::Medium,
                    elements::ColumnWidth::Wide => own::ColumnWidth::Wide,
                },
                sorts: column.sorts,
                at_end: column.at_end,
                on_phone: column.on_phone,
            };
            own::Rows {
                label: rows.label,
                look: match rows.look {
                    elements::RowsLook::List => own::RowsLook::List,
                    elements::RowsLook::Table => own::RowsLook::Table,
                    elements::RowsLook::Tiles => own::RowsLook::Tiles,
                    elements::RowsLook::Messages => own::RowsLook::Messages,
                },
                columns: rows.columns.into_iter().map(column).collect(),
                version: rows.version,
                total: rows.total,
                choose: match rows.choose {
                    elements::Choose::None => own::Choose::None,
                    elements::Choose::One => own::Choose::One,
                    elements::Choose::Many => own::Choose::Many,
                },
                chosen: rows.chosen,
                sort: rows.sort.map(|sort| own::Sort {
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

        fn choice(choice: elements::Choice) -> own::Choice {
            let option = |option: elements::OptionRow| own::OptionRow {
                key: option.key,
                label: option.label,
                detail: option.detail,
                icon: option.icon,
            };
            own::Choice {
                label: choice.label,
                look: match choice.look {
                    elements::ChoiceLook::Menu => own::ChoiceLook::Menu,
                    elements::ChoiceLook::Radio => own::ChoiceLook::Radio,
                    elements::ChoiceLook::Segments => own::ChoiceLook::Segments,
                },
                options: choice.options.into_iter().map(option).collect(),
                chosen: choice.chosen,
                many: choice.many,
                enabled: choice.enabled,
            }
        }

        fn field(field: elements::Field) -> own::Field {
            own::Field {
                label: field.label,
                kind: match field.kind {
                    elements::FieldKind::Line => own::FieldKind::Line,
                    elements::FieldKind::Lines => own::FieldKind::Lines,
                    elements::FieldKind::Search => own::FieldKind::Search,
                    elements::FieldKind::Number => own::FieldKind::Number,
                    elements::FieldKind::Date => own::FieldKind::Date,
                    elements::FieldKind::Email => own::FieldKind::Email,
                    elements::FieldKind::WebAddress => own::FieldKind::WebAddress,
                },
                value: field.value,
                hint: field.hint,
                max_bytes: field.max_bytes,
                enabled: field.enabled,
                required: field.required,
                problem: field.problem,
                tells: match field.tells {
                    elements::Tells::OnSend => own::Tells::OnSend,
                    elements::Tells::WhileTyping => own::Tells::WhileTyping,
                },
            }
        }

        fn menu(menu: elements::Menu) -> own::Menu {
            let item = |item: elements::MenuItem| own::MenuItem {
                id: item.id,
                label: item.label,
                icon: item.icon,
                enabled: item.enabled,
                checked: item.checked,
                danger: item.danger,
                copies: item.copies,
                menu: item.menu,
            };
            own::Menu {
                label: menu.label,
                items: menu.items.into_iter().map(item).collect(),
            }
        }

        fn body(body: elements::Body, names: &Names) -> own::Body {
            use elements::Body as Said;
            use own::Body;
            match body {
                Said::Group(group) => Body::Group(own::Group {
                    label: group.label,
                    arrangement: match group.arrangement {
                        elements::Arrangement::Column => own::Arrangement::Column,
                        elements::Arrangement::Row => own::Arrangement::Row,
                        elements::Arrangement::Grid => own::Arrangement::Grid,
                        elements::Arrangement::Toolbar => own::Arrangement::Toolbar,
                        elements::Arrangement::Card => own::Arrangement::Card,
                        elements::Arrangement::Section => own::Arrangement::Section,
                        elements::Arrangement::Bullets => own::Arrangement::Bullets,
                        elements::Arrangement::Numbers => own::Arrangement::Numbers,
                    },
                    accepts: drops(group.accepts),
                    scrolls: group.scrolls,
                }),
                Said::Split(split) => Body::Split(own::Split {
                    side_label: split.side_label,
                    main_label: split.main_label,
                    main_shown: split.main_shown,
                }),
                Said::Form(form) => Body::Form(own::Form {
                    label: form.label,
                    send_label: form.send_label,
                    enabled: form.enabled,
                }),
                Said::Text(text) => Body::Text(own::Text {
                    role: match text.role {
                        elements::TextRole::Heading(level) => own::TextRole::Heading(level),
                        elements::TextRole::Paragraph => own::TextRole::Paragraph,
                        elements::TextRole::Code => own::TextRole::Code,
                        elements::TextRole::Quote => own::TextRole::Quote,
                        elements::TextRole::Caption => own::TextRole::Caption,
                    },
                    spans: spans(text.spans),
                }),
                Said::Image(image) => Body::Image(own::Image {
                    source: picture(image.source, names),
                    alt: image.alt,
                    size: match image.size {
                        elements::Size::Small => own::Size::Small,
                        elements::Size::Medium => own::Size::Medium,
                        elements::Size::Large => own::Size::Large,
                        elements::Size::Full => own::Size::Full,
                    },
                }),
                Said::Badge(it) => Body::Badge(badge(it)),
                Said::Rule => Body::Rule,
                Said::Button(button) => Body::Button(own::Button {
                    label: button.label,
                    icon: button.icon,
                    look: match button.look {
                        elements::Look::Plain => own::Look::Plain,
                        elements::Look::Primary => own::Look::Primary,
                        elements::Look::Quiet => own::Look::Quiet,
                        elements::Look::Danger => own::Look::Danger,
                    },
                    enabled: button.enabled,
                    menu: button.menu,
                    copies: button.copies,
                    badge: button.badge.map(badge),
                }),
                Said::Toggle(toggle) => Body::Toggle(own::Toggle {
                    label: toggle.label,
                    on: toggle.on,
                    enabled: toggle.enabled,
                }),
                Said::Choice(it) => Body::Choice(choice(it)),
                Said::Field(it) => Body::Field(field(it)),
                Said::Editor(editor) => Body::Editor(own::Editor {
                    label: editor.label,
                    read_only: editor.read_only,
                    wraps: editor.wraps,
                    fixed_width: editor.fixed_width,
                }),
                Said::Slider(slider) => Body::Slider(own::Slider {
                    label: slider.label,
                    value: slider.value,
                    least: slider.least,
                    most: slider.most,
                    step: slider.step,
                    enabled: slider.enabled,
                }),
                Said::Tabs(tabs) => Body::Tabs(own::Tabs {
                    label: tabs.label,
                    chosen: tabs.chosen,
                }),
                Said::Page(page) => Body::Page(own::Page {
                    label: page.label,
                    icon: page.icon,
                    badge: page.badge.map(badge),
                }),
                Said::Menu(it) => Body::Menu(menu(it)),
                Said::Dialog(dialog) => Body::Dialog(own::Dialog {
                    title: dialog.title,
                    confirm: dialog.confirm,
                    cancel: dialog.cancel,
                    danger: dialog.danger,
                    enabled: dialog.enabled,
                }),
                Said::Rows(it) => Body::Rows(rows(it)),
                Said::Progress(progress) => Body::Progress(own::Progress {
                    label: progress.label,
                    done: progress.done,
                    of: progress.of,
                    cancel: progress.cancel,
                }),
                Said::Status(status) => Body::Status(own::Status {
                    text: status.text,
                    tone: tone(status.tone),
                }),
                Said::FileButton(button) => Body::FileButton(own::FileButton {
                    label: button.label,
                    icon: button.icon,
                    pick: match button.pick {
                        elements::Pick::OneFile => own::Pick::OneFile,
                        elements::Pick::ManyFiles => own::Pick::ManyFiles,
                    },
                    accepts: button.accepts,
                    may_change: button.may_change,
                    enabled: button.enabled,
                }),
                Said::Surface(surface) => {
                    let hears = |flag| surface.inputs.contains(flag);
                    let inputs = own::Inputs::default()
                        .with(own::Inputs::KEYS, hears(elements::Inputs::KEYS))
                        .with(own::Inputs::TEXT, hears(elements::Inputs::TEXT))
                        .with(own::Inputs::POINTER, hears(elements::Inputs::POINTER))
                        .with(own::Inputs::PAD, hears(elements::Inputs::PAD));
                    Body::Surface(own::Surface {
                        label: surface.label,
                        width: surface.width,
                        height: surface.height,
                        inputs,
                        sound: surface.sound,
                        shows: surface.shows,
                    })
                }
            }
        }

        fn element(element: elements::Element, names: &Names) -> own::Element {
            own::Element {
                id: element.id,
                parent: element.parent,
                shown_on: match element.shown_on {
                    elements::ShownOn::EveryWidth => own::ShownOn::EveryWidth,
                    elements::ShownOn::WideOnly => own::ShownOn::WideOnly,
                    elements::ShownOn::PhoneOnly => own::ShownOn::PhoneOnly,
                },
                body: body(element.body, names),
            }
        }

        // -- to the app --------------------------------------------------------------

        fn width_out(width: own::WindowWidth) -> screen::WindowWidth {
            match width {
                own::WindowWidth::Compact => screen::WindowWidth::Compact,
                own::WindowWidth::Medium => screen::WindowWidth::Medium,
                own::WindowWidth::Wide => screen::WindowWidth::Wide,
            }
        }

        fn file(file: own::FileRef, state: &mut ComponentState) -> types::File {
            types::File {
                grant: given(state, file.grant),
                name: file.name,
                size: file.size,
                media_type: file.media_type,
                may_change: file.may_change,
            }
        }

        fn file_list(files: Vec<own::FileRef>, state: &mut ComponentState) -> Vec<types::File> {
            files.into_iter().map(|it| file(it, state)).collect()
        }

        fn form_value(sent: own::FormValue) -> screen::FormValue {
            screen::FormValue {
                id: sent.id,
                value: match sent.value {
                    own::Value::Text(text) => screen::Value::Text(text),
                    own::Value::On(on) => screen::Value::On(on),
                    own::Value::Chosen(keys) => screen::Value::Chosen(keys),
                    own::Value::Number(number) => screen::Value::Number(number),
                },
            }
        }

        fn happening(what: own::Happening, state: &mut ComponentState) -> screen::Happening {
            use own::Happening as Did;
            use screen::Happening;
            match what {
                Did::Pressed(id) => Happening::Pressed(id),
                Did::RowPressed(id, key, item) => Happening::RowPressed((id, key, item)),
                Did::RowOpened(id, key) => Happening::RowOpened((id, key)),
                Did::RowUnfolded(id, key, open) => Happening::RowUnfolded((id, key, open)),
                Did::RowsChosen(id, keys) => Happening::RowsChosen((id, keys)),
                Did::Sorted(id, column, down) => Happening::Sorted((id, column, down)),
                Did::Toggled(id, on) => Happening::Toggled((id, on)),
                Did::Chosen(id, keys) => Happening::Chosen((id, keys)),
                Did::Typed(id, text) => Happening::Typed((id, text)),
                Did::Slid(id, value) => Happening::Slid((id, value)),
                Did::FormSent(id, values) => {
                    Happening::FormSent((id, values.into_iter().map(form_value).collect()))
                }
                Did::PageShown(id, page) => Happening::PageShown((id, page)),
                Did::Confirmed(id) => Happening::Confirmed(id),
                Did::Left(id) => Happening::Left(id),
                Did::Edited(id, revision) => Happening::Edited((id, revision)),
                Did::Selected(id, from, to) => Happening::Selected((id, from, to)),
                Did::DroppedOn(id, row, dropped) => {
                    let dropped = match dropped {
                        own::Dropped::Rows(from, keys) => screen::Dropped::Rows((from, keys)),
                        own::Dropped::Files(files) => {
                            screen::Dropped::Files(file_list(files, state))
                        }
                    };
                    Happening::DroppedOn((id, row, dropped))
                }
                Did::FilesChosen(id, files) => {
                    Happening::FilesChosen((id, file_list(files, state)))
                }
                Did::FilesRefused(id, why) => Happening::FilesRefused((id, why)),
                Did::Key(id, key) => {
                    let key = screen::KeyPress {
                        code: key.code,
                        text: key.text,
                        down: key.down,
                        repeated: key.repeated,
                    };
                    Happening::Key((id, key))
                }
                Did::Pointer(id, pointer) => {
                    let pointer = screen::Pointer {
                        kind: match pointer.kind {
                            own::PointerKind::Move => screen::PointerKind::Move,
                            own::PointerKind::Down => screen::PointerKind::Down,
                            own::PointerKind::Up => screen::PointerKind::Up,
                            own::PointerKind::Wheel => screen::PointerKind::Wheel,
                            own::PointerKind::Leave => screen::PointerKind::Leave,
                        },
                        x: pointer.x,
                        y: pointer.y,
                        buttons: pointer.buttons,
                        wheel_x: pointer.wheel_x,
                        wheel_y: pointer.wheel_y,
                    };
                    Happening::Pointer((id, pointer))
                }
                Did::Pad(id, pad) => {
                    let pad = screen::Pad {
                        buttons: pad.buttons,
                        left_x: pad.left_x,
                        left_y: pad.left_y,
                        right_x: pad.right_x,
                        right_y: pad.right_y,
                    };
                    Happening::Pad((id, pad))
                }
                Did::RowsWanted(id, version, first, count) => {
                    Happening::RowsWanted((id, version, first, count))
                }
                Did::WindowShown(width) => Happening::WindowShown(width_out(width)),
                Did::WindowHidden => Happening::WindowHidden,
                Did::WindowClosed => Happening::WindowClosed,
                Did::SurfaceActive(id, active) => Happening::SurfaceActive((id, active)),
                Did::Moved(number, done, of) => Happening::Moved((number, done, of)),
                Did::Ended(number, ending) => {
                    let ending = match ending {
                        own::Ending::Done(size) => screen::Ending::Done(size),
                        own::Ending::Failed(why) => screen::Ending::Failed(refused(why)),
                        own::Ending::Cancelled => screen::Ending::Cancelled,
                    };
                    Happening::Ended((number, ending))
                }
                Did::ServiceChanged(name) => Happening::ServiceChanged(name),
            }
        }
    };
}
pub(in crate::providers::component) use larger_calls;
