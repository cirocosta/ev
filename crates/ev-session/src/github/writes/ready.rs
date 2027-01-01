//! Marking a pull request ready for review.
use super::{
    super::{Access, Service, Transport},
    OperationRequest, Outcome, Phase, Record, retryable, status,
};
use crate::{Result, SessionError, now};
use serde_json::{Value, json};

impl Service {
    pub(super) async fn ready_record_target(&self, record: &Record) -> Result<Value> {
        let (owner, name) = record.repository.split_once('/').unwrap_or_default();
        let access = self.access(owner, name).await.map_err(retryable)?;
        if access.credential != record.credential {
            return Err(SessionError::unavailable(
                "GitHub account changed; status withheld",
            ));
        }
        let observation = self
            .ready_observation(&access, record.request.number.unwrap_or_default())
            .await
            .map_err(|_| {
                SessionError::unavailable("Could not verify GitHub viewer; status withheld")
            })?;
        if observation["viewer"]["id"].as_str() != record.request.viewer_node_id.as_deref() {
            return Err(SessionError::unavailable(
                "GitHub account changed; status withheld",
            ));
        }
        let target = &observation["repository"]["pullRequest"];
        if target["id"].as_str() != record.request.pull_node_id.as_deref() {
            return Err(SessionError::unavailable(
                "GitHub pull request changed; status withheld",
            ));
        }
        Ok(target.clone())
    }

    pub(super) async fn inspect_ready(&self, mut record: Record, reconcile: bool) -> Result<Value> {
        if record.phase == Phase::Claimed {
            record = self.interrupted(record).await?;
        }
        if record.request.pull_node_id.is_none() {
            return Ok(status(&record));
        }
        let target = self.ready_record_target(&record).await?;
        if record.phase == Phase::Queued || (!reconcile && record.phase == Phase::Unknown) {
            return Ok(status(&record));
        }
        if record.phase != Phase::Unknown {
            let mut result = status(&record);
            result["historical"] = json!(true);
            return Ok(result);
        }
        if target["state"] == "OPEN" && target["isDraft"] == false {
            record.phase = Phase::Applied;
            record.receipt = ready_receipt(&record.request, "ready_on_github");
            record.reconciled = true;
            record.finished = now();
            record.error = Value::Null;
            self.save(&record).await?;
            self.fence_ready_pull_list(&record.repository);
        }
        let mut result = status(&record);
        result["ready_observation"] = json!(ready_state(&target));
        Ok(result)
    }

    pub(super) async fn ready_target(
        &self,
        access: &Access,
        request: &mut OperationRequest,
    ) -> Result<Value> {
        let data = self
            .ready_observation(access, request.number.unwrap_or_default())
            .await?;
        let pull = &data["repository"]["pullRequest"];
        if request.pull_node_id.is_none() {
            request.pull_node_id = pull["id"].as_str().map(str::to_owned);
            request.viewer_node_id = data["viewer"]["id"].as_str().map(str::to_owned);
        }
        if data["viewer"]["id"].as_str() != request.viewer_node_id.as_deref()
            || pull["id"].as_str() != request.pull_node_id.as_deref()
        {
            return Err(SessionError::unavailable(
                "GitHub viewer or pull request changed",
            ));
        }
        Ok(pull.clone())
    }

    /// Whether the server's account may mark a pull request ready, and the
    /// viewer and pull request a mark-ready write must pin. Kept apart from
    /// the detail so reading a draft never waits on this GraphQL read; the
    /// write checks both again before it dispatches.
    pub async fn pull_ready(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let observation = self.ready_observation(&access, number).await?;
        let pull = &observation["repository"]["pullRequest"];
        let eligible =
            pull["state"] == "OPEN" && pull["isDraft"] == true && pull["viewerCanUpdate"] == true;
        let ready = eligible.then(
            || json!({"pull_node_id": pull["id"], "viewer_node_id": observation["viewer"]["id"]}),
        );
        Ok(json!({"number": number, "ready": ready}))
    }

    pub(super) async fn ready_observation(&self, access: &Access, number: u64) -> Result<Value> {
        let (owner, name) = (&access.owner, &access.name);
        let body = json!({"query":"query($owner:String!,$name:String!,$number:Int!){viewer{id} repository(owner:$owner,name:$name){pullRequest(number:$number){id state isDraft viewerCanUpdate}}}","variables":{"owner":owner,"name":name,"number":number}});
        let answer = self
            .graphql_read(&access.settings, &body)
            .await
            .map_err(|_| SessionError::unavailable("GitHub readiness check failed"))?;
        let data = &answer.body["data"];
        let pull = &data["repository"]["pullRequest"];
        if !answer.status.is_success()
            || answer.body.get("errors").is_some()
            || !data["viewer"]["id"]
                .as_str()
                .is_some_and(crate::github::capture::valid_thread_id)
            || !pull["id"]
                .as_str()
                .is_some_and(crate::github::capture::valid_thread_id)
            || pull["isDraft"].as_bool().is_none()
            || !matches!(pull["state"].as_str(), Some("OPEN" | "CLOSED" | "MERGED"))
        {
            return Err(SessionError::unavailable(
                "Could not verify GitHub viewer and pull request",
            ));
        }
        Ok(data.clone())
    }

    pub(super) async fn dispatch_ready(
        &self,
        access: &Access,
        request: &OperationRequest,
    ) -> Outcome {
        let body = json!({"query":"mutation($input:MarkPullRequestReadyForReviewInput!){markPullRequestReadyForReview(input:$input){pullRequest{id isDraft state}}}","variables":{"input":{"pullRequestId":request.pull_node_id,"clientMutationId":request.id}}});
        match self.graphql_mutation(&access.settings, &body).await {
            Ok(answer) if answer.status.is_success() && answer.body.get("errors").is_none() => {
                let pull = &answer.body["data"]["markPullRequestReadyForReview"]["pullRequest"];
                if pull["id"].as_str() == request.pull_node_id.as_deref()
                    && pull["isDraft"] == false
                    && pull["state"] == "OPEN"
                {
                    Outcome::Applied(ready_receipt(request, "marked_ready"))
                } else {
                    Outcome::Unknown("GitHub returned an unusable ready receipt".into())
                }
            }
            Err(Transport::NotSent) => Outcome::not_sent(),
            _ => Outcome::Unknown("GitHub did not confirm the ready mutation".into()),
        }
    }
}

pub(super) fn ready_state(target: &Value) -> &'static str {
    match target["state"].as_str() {
        Some("CLOSED") => "closed",
        Some("MERGED") => "merged",
        _ if target["isDraft"] == true => "still_draft",
        _ => "ready",
    }
}

pub(super) fn ready_receipt(request: &OperationRequest, outcome: &str) -> Value {
    json!({"number":request.number,"pull_node_id":request.pull_node_id,"viewer_node_id":request.viewer_node_id,"ready_outcome":outcome})
}
