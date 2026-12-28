//! Archive: shows what is inside an archive, and has Home copy files out.
//!
//! The person opens an archive in Library. Home tells this app its address and
//! answers questions about that one file: what is in it, the beginning of one
//! text file, and to copy items into a folder of the person. The app never
//! gets the archive itself. Home copies only after the person confirmed it on
//! the page, once for each confirmation.
wit_bindgen::generate!({ path: "../../elastos/wit-bus-v2", world: "product-capsule-v2" });

pub mod model;

use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::{capabilities, providers, ui};
use model::{Model, Question};
use serde_json::Value;

/// Home answers within 28 s. While it still works on a large archive it says
/// so, and the app asks the same again: for half an hour at most.
const PATIENCE: usize = 72;
const NO_ANSWER: &str = "Home did not answer. Open the archive again from Library.";

struct Archive;

/// One question, and Home's words when it does not do it.
async fn ask(question: &Question) -> Result<Value, String> {
    for _ in 0..PATIENCE {
        let answer = ask_once(question).await.map_err(|error| match error {
            BusError::Timeout(_) => None,
            _ => Some(NO_ANSWER.to_string()),
        });
        let mut answer = match answer {
            Ok(answer) => answer,
            Err(None) => continue,
            Err(Some(why)) => return Err(why),
        };
        if answer["status"] == "ok" {
            return Ok(answer["data"].take());
        }
        if answer["code"] != "working" {
            return Err(answer["message"].as_str().unwrap_or(NO_ANSWER).to_string());
        }
    }
    Err("This takes too long. Try again later.".to_string())
}

async fn ask_once(question: &Question) -> Result<Value, BusError> {
    let resource = format!("localhost://object/{}", question.operation);
    let grant = capabilities::request(
        resource.clone(),
        vec![question.action.to_string()],
        question.reason.to_string(),
    )
    .await?;
    let request = InvokeRequest {
        resource,
        operation: question.operation.to_string(),
        grant: Some(grant.id),
        params: question.body.to_string().into_bytes(),
    };
    let (_, answer, end) = providers::invoke(request, None).await?;
    let answer = answer.collect().await;
    end.await?;
    serde_json::from_slice(&answer).map_err(|_| BusError::Internal(NO_ANSWER.into()))
}

impl exports::elastos::bus::lifecycle::Guest for Archive {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut model = Model::default();
        ui::present(model.page()).await?;
        while let Some(event) = events.next().await {
            let question = model.event(&event);
            ui::present(model.page()).await?;
            if let Some(question) = question {
                let answer = ask(&question).await;
                model.told(&question, answer);
                ui::present(model.page()).await?;
            }
        }
        Ok(())
    }
}
export!(Archive);
