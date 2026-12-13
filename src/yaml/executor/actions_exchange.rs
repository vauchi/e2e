// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Exchange action handlers.

use super::ScenarioExecutor;
use crate::error::{E2eError, E2eResult};
use crate::yaml::schema::{ActionStep, ActorRef};

impl ScenarioExecutor {
    pub(super) async fn action_generate_qr(
        &mut self,
        step: &ActionStep,
    ) -> E2eResult<Option<String>> {
        let actors = step.actor_refs()?;
        let actor = actors
            .first()
            .ok_or_else(|| E2eError::InvalidStep("generate_qr requires an actor".to_string()))?;
        let (user_name, device_idx) = ActorRef::parse(actor);
        let user = self.get_user(user_name)?;
        let user = user.read().await;

        let qr = if let Some(idx) = device_idx {
            let device = user
                .device(idx)
                .ok_or_else(|| E2eError::InvalidActor(format!("Device {} not found", idx)))?;
            device.read().await.generate_qr().await?
        } else {
            user.generate_qr().await?
        };

        Ok(Some(qr))
    }

    pub(super) async fn action_complete_exchange(
        &mut self,
        step: &ActionStep,
    ) -> E2eResult<Option<String>> {
        let actors = step.actor_refs()?;
        let qr_param = self.get_param_string(&step.params, "qr")?;
        let qr = self.interpolate_var(&qr_param);

        for actor in actors {
            let (user_name, device_idx) = ActorRef::parse(actor);
            let user = self.get_user(user_name)?;
            let user = user.read().await;

            if let Some(idx) = device_idx {
                let device = user
                    .device(idx)
                    .ok_or_else(|| E2eError::InvalidActor(format!("Device {} not found", idx)))?;
                device.read().await.complete_exchange(&qr).await?;
            } else {
                user.complete_exchange(&qr).await?;
            }
        }
        Ok(None)
    }

    pub(super) async fn action_exchange(&mut self, step: &ActionStep) -> E2eResult<Option<String>> {
        self.exchange_pair(step, "exchange").await
    }

    pub(super) async fn action_mutual_exchange(
        &mut self,
        step: &ActionStep,
    ) -> E2eResult<Option<String>> {
        self.exchange_pair(step, "mutual_exchange").await
    }

    /// The QR ceremony, then a sync round of both users that completes both
    /// ratchet directions. Core gives a device one sync a minute, and
    /// completing the exchange used this minute's, so each round runs on a
    /// minute of its own.
    async fn exchange_pair(
        &mut self,
        step: &ActionStep,
        action: &str,
    ) -> E2eResult<Option<String>> {
        let actors = step.actor_refs()?;
        if actors.len() != 2 {
            return Err(E2eError::InvalidStep(format!(
                "{action} requires exactly 2 actors"
            )));
        }
        let user_a = self.get_user(ActorRef::parse(actors[0]).0)?;
        let user_b = self.get_user(ActorRef::parse(actors[1]).0)?;

        user_a
            .read()
            .await
            .exchange_qr_with(&*user_b.read().await)
            .await?;
        for _ in 0..2 {
            self.clock_steps
                .advance_a_minute(self.relay_manager.as_ref(), self.users.values())
                .await?;
            user_a.read().await.sync_all().await?;
            user_b.read().await.sync_all().await?;
        }
        Ok(None)
    }
}
