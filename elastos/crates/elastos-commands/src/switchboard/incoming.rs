use super::*;

impl Inner {
    pub(super) fn take_message(
        &self,
        from: &str,
        to: &str,
        message: Message,
        service: Service,
    ) -> Taken {
        let attachments = &message.attachments;
        let subject = message.subject.as_deref();
        check_message(service, subject, &message.body, attachments)
            .map_err(|refusal| refusal.error)?;
        let mut state = self.locked();
        let mailbox = state.mailbox(to, service);
        let known = |it: &Waiting| {
            it.about == from && matches!(&it.event, Event::Received(old) if old.id == message.id)
        };
        // A module may bring the same message again.
        if mailbox.events.iter().any(known) {
            return Ok(());
        }
        if mailbox.messages() >= MAX_MESSAGES {
            return Err(CommandError::Busy);
        }
        if let Some(subject) = &message.subject {
            let mail = Mail {
                id: message.id.clone(),
                me: to.to_string(),
                from: from.to_string(),
                subject: subject.clone(),
            };
            push(&mut state.mails, mail, MAX_NOTES);
        }
        state
            .mailbox(to, service)
            .add(from, Owner::Anyone, Event::Received(message));
        Ok(())
    }

    pub(super) fn take_ring(&self, from: &str, to: &str, ring: Ring, service: Service) -> Taken {
        let hears = tracks(service, ring.camera, ring.microphone).map_err(|it| it.error)?;
        let place = (to.to_string(), ring.session.clone());
        let mut state = self.locked();
        if state.in_a_call(to) {
            return Err(CommandError::Busy);
        }
        if state.sessions.contains_key(&place) {
            return Err(CommandError::Rejected);
        }
        let session = Session {
            service,
            peer: from.to_string(),
            incoming: true,
            launch: None,
            rings_in: None,
            live: false,
            rung: true,
            over: false,
            sends: BTreeSet::new(),
            hears,
            frames: VecDeque::new(),
        };
        state.sessions.insert(place.clone(), session);
        state
            .mailbox(to, service)
            .add(from, Owner::Anyone, Event::Ringing(ring));
        drop(state);
        self.still_known(to, from, &place.1)?;
        // The caller's Home ends it. This is for one that is gone.
        self.ring_until(&place, self.limits.ring + self.limits.ring / 4);
        Ok(())
    }

    /// `from` answered the call that a person of this Home made.
    pub(super) fn take_answer(
        &self,
        from: &str,
        to: &str,
        id: &str,
        hears: BTreeSet<Track>,
    ) -> Taken {
        let place = (to.to_string(), id.to_string());
        let service = {
            let mut state = self.locked();
            let session = state.sessions.get(&place);
            let session = session
                .filter(|it| it.peer == from && !it.incoming && !it.live)
                .ok_or(CommandError::Rejected)?;
            let (service, launch) = (session.service, session.launch.clone());
            state.rung(&place);
            let session = state.sessions.get_mut(&place).expect("found above");
            session.live = true;
            session.hears = hears;
            let owner = Owner::Launch(launch.unwrap_or_default());
            state
                .mailbox(to, service)
                .add(from, owner, Event::Answered(id.to_string()));
            service
        };
        self.open_way(service, &place, from);
        Ok(())
    }

    pub(super) fn take_listener(&self, from: &str, to: &str, id: String, channel: &str) -> Taken {
        {
            let mut state = self.locked();
            let mut own = state.streams.iter_mut();
            let stream = own.find(|((me, _), stream)| me == to && stream.channel == channel);
            let (_, stream) = stream.ok_or(CommandError::Unreachable)?;
            if stream.listeners.len() >= MAX_LISTENERS {
                return Err(CommandError::Busy);
            }
            let listener = Listener {
                person: from.to_string(),
                paused: false,
            };
            stream.listeners.insert(id.clone(), listener);
        }
        self.still_known(to, from, &id)?;
        self.open_way(Service::Streaming, &(to.to_string(), id), from);
        Ok(())
    }

    pub(super) fn take_steering(
        &self,
        from: &str,
        to: &str,
        id: &str,
        position: Option<u64>,
    ) -> Taken {
        let mut state = self.locked();
        let own = state.streams.iter_mut().filter(|((me, _), _)| me == to);
        for (_, stream) in own {
            let listener = stream.listeners.get_mut(id);
            let Some(listener) = listener.filter(|listener| listener.person == from) else {
                continue;
            };
            listener.paused = position.is_none();
            let module = self.modules.get(&Service::Streaming);
            if let (Some(position), Some(module)) = (position, module) {
                // Still under the lock, so no newer frame comes in between.
                for frame in stream.window.iter().filter(|it| it.position >= position) {
                    module.frame(to, from, id, frame);
                }
            }
            return Ok(());
        }
        Err(CommandError::Rejected)
    }

    pub(super) fn take_screen(&self, from: &str, to: &str, id: String) -> Taken {
        let mut state = self.locked();
        let session = state.sessions.get_mut(&(to.to_string(), id));
        let session = session
            .filter(|it| it.peer == from && it.live && it.service == Service::Videocall)
            .ok_or(CommandError::Rejected)?;
        session.hears.insert(Track::Screen);
        Ok(())
    }

    pub(super) fn take_read(&self, from: &str, to: &str, id: &str) -> Taken {
        let mut state = self.locked();
        let known = |sent: &Sent| sent.id == id && sent.me == to && sent.to == from;
        let at = state.sent.iter().position(known);
        let at = at.ok_or(CommandError::Rejected)?;
        state.delivered(id);
        let sent = state.sent.remove(at).expect("found above");
        let owner = Owner::App(sent.app);
        state
            .mailbox(to, sent.service)
            .add(from, owner, Event::Read(id.to_string()));
        Ok(())
    }
}
