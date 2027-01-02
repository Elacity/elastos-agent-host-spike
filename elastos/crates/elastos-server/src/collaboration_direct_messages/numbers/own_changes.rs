//! Taking, giving back and offering a person's own number.

use super::*;

impl CollaborationDirectMessageService {
    /// A number for this person, one that they gave back, or one that somebody
    /// passes on to them: `from`, whom they saw offer it ([`Offered::from`]).
    pub(crate) async fn take_number(
        &self,
        principal_id: &str,
        digits: u8,
        again: Option<ElastosNumber>,
        from: Option<&str>,
    ) -> Result<(), &'static str> {
        let (_alone, context, desk) = self.alone(principal_id).await?;
        let (data, key) = (context.contact_store.data_root(), own_key(&context, &desk));
        let looked = self.look_at_own(&context, &desk, None).await;
        looked.map_err(told)?;
        let turn = match (&again, from) {
            (None, _) => 0,
            (Some(number), None) => {
                let mine = mine(data, &key.0, &key.1).map_err(not_saved);
                mine.map_err(told)?.turn(number)
            }
            (Some(number), Some(from)) => {
                let memory = self.number_memory();
                let mut offers = memory.own.get(&key).into_iter().flat_map(|it| &it.offers);
                let seen =
                    offers.find(|it| it.number == *number && person_key(&key.0, &it.from) == from);
                seen.ok_or(told(Refused::Older))?.turn
            }
        };
        let take = Ask::Take {
            digits,
            again: again.clone(),
            turn,
        };
        let answer = self.ask_book(&context, &desk, take, ASK_WAIT).await;
        let taken = match answer.and_then(|it| card_in(&context, &desk, it, again.as_ref())) {
            Ok((_, card)) => card,
            Err(why) => {
                // The book has it for nobody or for somebody else. It is no
                // number that this person can take again.
                let gone = matches!(why, Refused::Unknown | Refused::NotYours);
                if let Some(number) = again.filter(|_| gone) {
                    let kept = self.keep(&context, &desk, |mine, _| {
                        mine.rests_no_more(&number);
                        Ok(())
                    });
                    kept.map_err(told)?;
                }
                return Err(self.after_refusal(&context, &desk, why).await);
            }
        };
        // The book can have had it in use for them already, and the card does not
        // say to whom it is offered. So Home keeps the number together with that,
        // or nothing: whoever asks again gets the same number.
        let looked = self.look_at_own(&context, &desk, Some(&taken)).await;
        looked.map_err(told)?;
        let own = self.own_card(data, &desk, &key.0).map_err(told)?;
        if own.is_none_or(|own| own.number != taken.number) {
            return Err(told(Refused::Older));
        }
        self.say_here(&context, &desk).await;
        Ok(())
    }

    /// The book knows something that this device does not. Home looks, so that
    /// the person sees it beside the words.
    pub(super) async fn after_refusal(
        &self,
        context: &DirectContext,
        desk: &Desk,
        why: Refused,
    ) -> &'static str {
        if knows_more(why) || why == Refused::TooMany {
            let _ = self.look_at_own(context, desk, None).await;
        }
        told(why)
    }

    /// The card of the number in use, when it is the one that the person `saw`.
    /// The book does what they ask only at the turn of this card, so nothing
    /// happens to a number that changed since.
    pub(super) fn number_in_use(
        &self,
        context: &DirectContext,
        desk: &Desk,
        saw: &ElastosNumber,
    ) -> Result<Card, &'static str> {
        let person = &context.profile.document().profile_did;
        let card = self.own_card(context.contact_store.data_root(), desk, person);
        let card = card.map_err(told)?;
        let card = card.ok_or(say!("server.you_have_no_number"))?;
        match card.number == *saw {
            true => Ok(card),
            false => Err(told(Refused::Older)),
        }
    }

    /// `Ok(false)`: they are without it, and nobody can take it again.
    pub(crate) async fn give_number_back(
        &self,
        principal_id: &str,
        number: &ElastosNumber,
    ) -> Result<bool, &'static str> {
        let (_alone, context, desk) = self.alone(principal_id).await?;
        let card = self.number_in_use(&context, &desk, number)?;
        let back = Ask::GiveBack {
            number: card.number.clone(),
            turn: card.turn,
        };
        let answer = self.ask_book(&context, &desk, back, ASK_WAIT).await;
        let rests = match answer {
            // A book that was put back has it at rest beside another number, or
            // has forgotten it. The person is without it, as they want.
            Ok(Answer::Done {}) | Err(Refused::HasNumber) => true,
            Err(Refused::Unknown | Refused::NotYours) => false,
            // Another device did it, or the first answer was lost.
            Err(Refused::GivenBack) if self.look_at_own(&context, &desk, None).await.is_ok() => {
                return Ok(true);
            }
            Ok(_) => return Err(told(Refused::NoAnswer)),
            Err(why) => return Err(self.after_refusal(&context, &desk, why).await),
        };
        let kept = self.keep(&context, &desk, |mine, heard| {
            mine.card = None;
            mine.offered_to = None;
            if rests {
                mine.rest(card.number, card.turn.saturating_add(1));
            }
            heard.last = None;
            heard.silent = false;
            Ok(())
        });
        kept.map_err(|_| say!("server.the_number_was_given_back_and_home_could_not"))?;
        match answer {
            // It is not theirs in the book, and they do not want it either.
            Err(Refused::NotYours) => Err(told(Refused::NotYours)),
            _ => Ok(rests),
        }
    }

    /// Offers this person's number to one of their contacts, by the ID that
    /// [`NumberView::contacts`] has. `None` takes the offer back. The number
    /// stays with this person until the other one takes it.
    pub(crate) async fn offer_number(
        &self,
        principal_id: &str,
        number: &ElastosNumber,
        to: Option<&str>,
    ) -> Result<(), &'static str> {
        let (_alone, context, desk) = self.alone(principal_id).await?;
        let card = self.number_in_use(&context, &desk, number)?;
        let person = card.person;
        let to = match to {
            None => None,
            Some(id) => {
                let contacts = contacts_of(&context)
                    .map_err(|_| say!("server.home_cannot_read_your_contacts_now"))?;
                let mut contacts = contacts.into_iter().map(|(did, _)| did);
                let meant = contacts.find(|did| person_key(&person, did) == id);
                Some(meant.ok_or(say!("server.this_person_is_not_one_of_your_contacts_any"))?)
            }
        };
        let pass = Ask::Pass {
            number: card.number,
            to: to.clone().unwrap_or(person),
            turn: card.turn,
        };
        let answer = self.ask_book(&context, &desk, pass, ASK_WAIT).await;
        let kept = answer.and_then(|answer| {
            let (signed, _) = card_in(&context, &desk, answer, Some(number))?;
            self.keep(&context, &desk, |mine, heard| {
                mine.card = Some(signed);
                mine.offered_to = to;
                heard.silent = false;
                Ok(())
            })
        });
        match kept {
            Ok(()) => Ok(()),
            Err(why) => Err(self.after_refusal(&context, &desk, why).await),
        }
    }
}
