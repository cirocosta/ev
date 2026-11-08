//! Durable canvas admission and projection. Owners serialize checks and append.
use super::State;
use crate::{
    CanvasDecision, CanvasDecisionKind, CanvasProposal, CanvasRequest, CanvasSave, Event, Input,
};

const MAX_SCENES: usize = 8;
const MAX_REVISIONS: usize = 128;
const MAX_REQUESTS: usize = 32;
const MAX_BYTES: usize = 16 << 20;
const MAX_PROPOSAL_BYTES: usize = 64 << 10;

fn size<T: serde::Serialize>(value: &T) -> Result<usize, String> {
    serde_json::to_vec(value)
        .map(|v| v.len())
        .map_err(|e| e.to_string())
}

impl State {
    fn canvas_room(&self, bytes: usize) -> Result<(), String> {
        if bytes > MAX_BYTES.saturating_sub(self.canvas.retained_bytes) {
            Err("canvas byte limit reached".into())
        } else {
            Ok(())
        }
    }

    pub fn canvas_request(&self, id: &str) -> Option<&CanvasRequest> {
        self.canvas.requests.iter().find(|r| r.id == id)
    }

    pub(super) fn check_canvas_input(&self, input: &Input) -> Result<(), String> {
        let Some(context) = &input.canvas else {
            return Ok(());
        };
        if self.closed
            || !crate::is_lower_hex(&input.id, 32)
            || self.canvas.requests.len() >= MAX_REQUESTS
        {
            return Err("invalid or excessive canvas request".into());
        }
        let scene = self
            .canvas
            .scene(&context.scene, context.revision)
            .ok_or("canvas revision not found")?;
        let mut selected = std::collections::HashSet::new();
        if context.selected.is_empty()
            || context
                .selected
                .iter()
                .any(|id| !selected.insert(id) || !scene.marks.iter().any(|m| &m.id == id))
        {
            return Err("invalid canvas selection".into());
        }
        if input.text.len() > 4000 {
            return Err("canvas instruction too large".into());
        }
        let request = CanvasRequest {
            id: input.id.clone(),
            context: context.clone(),
            turn: None,
            active: false,
            discarded: false,
            inherited: false,
        };
        self.canvas_room(size(&request)? + 1024)
    }

    /// An identical retry returns its original receipt; it must not be appended again.
    pub fn check_canvas_save<'a>(
        &'a self,
        save: &CanvasSave,
    ) -> Result<Option<&'a CanvasSave>, String> {
        if self.closed {
            return Err("session is closed".into());
        }
        if !crate::is_lower_hex(&save.operation, 32) {
            return Err("invalid canvas operation".into());
        }
        if let Some(previous) = self
            .canvas
            .saves
            .iter()
            .find(|s| s.operation == save.operation)
        {
            return if previous == save {
                Ok(Some(previous))
            } else {
                Err("canvas operation conflict".into())
            };
        }
        if self
            .canvas
            .decisions
            .iter()
            .any(|d| d.operation == save.operation)
        {
            return Err("canvas operation conflict".into());
        }
        save.scene.validate()?;
        if size(save)? > crate::CANVAS_MAX_SCENE_BYTES {
            return Err("canvas save event too large".into());
        }
        let latest = self.canvas.latest(&save.scene.id);
        let revision = latest.map_or(0, |s| s.revision);
        if save.expected_revision != revision
            || revision.checked_add(1) != Some(save.scene.revision)
        {
            return Err("canvas revision changed".into());
        }
        if self
            .canvas
            .scenes
            .iter()
            .filter(|s| s.id == save.scene.id)
            .count()
            >= MAX_REVISIONS
            || (latest.is_none()
                && self
                    .canvas
                    .scenes
                    .iter()
                    .filter(|s| s.revision == 1)
                    .count()
                    >= MAX_SCENES)
        {
            return Err("canvas history limit reached".into());
        }
        self.canvas_room(size(save)? + size(&save.scene)?)?;
        Ok(None)
    }

    /// A proposal identity is the human input id, not a model-supplied id.
    pub fn check_canvas_proposal<'a>(
        &'a self,
        proposal: &CanvasProposal,
    ) -> Result<Option<&'a CanvasProposal>, String> {
        if self.closed {
            return Err("session is closed".into());
        }
        let request = self
            .canvas_request(&proposal.request)
            .ok_or("canvas request not found")?;
        if request.inherited {
            return Err("inherited canvas request is read-only".into());
        }
        if let Some(previous) = self
            .canvas
            .proposals
            .iter()
            .find(|p| p.request == proposal.request)
        {
            let mut normalized = previous.clone();
            normalized.decision = None;
            normalized.reason = normalized.reason.trim().to_owned();
            let mut candidate = proposal.clone();
            candidate.reason = candidate.reason.trim().to_owned();
            return if normalized == candidate {
                Ok(Some(previous))
            } else {
                Err("canvas proposal conflict".into())
            };
        }
        if request.discarded
            || !request.active
            || request.turn.is_none()
            || request.turn != self.turn
            || self.turn.is_none()
        {
            return Err("canvas request is not active".into());
        }
        if proposal.decision.is_some()
            || proposal.scene != request.context.scene
            || proposal.revision != request.context.revision
            || proposal.selected != request.context.selected
            || proposal.reason.trim().is_empty()
            || proposal.reason.len() > 1000
            || proposal.additions.is_empty()
        {
            return Err("invalid canvas proposal".into());
        }
        if size(proposal)? > MAX_PROPOSAL_BYTES {
            return Err("canvas proposal too large".into());
        }
        let scene = self
            .canvas
            .scene(&proposal.scene, proposal.revision)
            .ok_or("canvas revision not found")?;
        if proposal.additions.iter().any(|mark| {
            self.canvas
                .scenes
                .iter()
                .filter(|s| s.id == scene.id)
                .any(|s| s.marks.iter().any(|m| m.id == mark.id))
        }) {
            return Err("canvas addition id already used".into());
        }
        scene.append_additions(&proposal.additions)?;
        self.canvas_room(size(proposal)? + 16)?;
        Ok(None)
    }

    /// Reject permits a stale base; accept compares the latest revision.
    pub fn check_canvas_decision<'a>(
        &'a self,
        decision: &CanvasDecision,
    ) -> Result<Option<&'a CanvasDecision>, String> {
        if self.closed {
            return Err("session is closed".into());
        }
        if !crate::is_lower_hex(&decision.operation, 32) {
            return Err("invalid canvas operation".into());
        }
        if let Some(previous) = self
            .canvas
            .decisions
            .iter()
            .find(|d| d.operation == decision.operation)
        {
            return if previous == decision {
                Ok(Some(previous))
            } else {
                Err("canvas operation conflict".into())
            };
        }
        if self
            .canvas
            .saves
            .iter()
            .any(|s| s.operation == decision.operation)
        {
            return Err("canvas operation conflict".into());
        }
        let proposal = self
            .canvas
            .proposals
            .iter()
            .find(|p| p.request == decision.proposal)
            .ok_or("canvas proposal not found")?;
        if self
            .canvas_request(&proposal.request)
            .is_none_or(|r| r.inherited)
        {
            return Err("inherited canvas proposal is read-only".into());
        }
        if proposal.decision.is_some() {
            return Err("canvas proposal already decided".into());
        }
        let mut bytes = size(decision)?;
        if bytes > crate::CANVAS_MAX_SCENE_BYTES {
            return Err("canvas decision event too large".into());
        }
        if decision.decision == CanvasDecisionKind::Accept {
            let scene = self
                .canvas
                .latest(&proposal.scene)
                .ok_or("canvas scene not found")?;
            if decision.expected_revision != scene.revision || scene.revision != proposal.revision {
                return Err("canvas revision changed".into());
            }
            if self
                .canvas
                .scenes
                .iter()
                .filter(|s| s.id == scene.id)
                .count()
                >= MAX_REVISIONS
            {
                return Err("canvas history limit reached".into());
            }
            let mut next = scene.append_additions(&proposal.additions)?;
            next.revision = scene
                .revision
                .checked_add(1)
                .ok_or("canvas revision overflow")?;
            next.preview = decision
                .preview
                .clone()
                .ok_or("accepted canvas needs preview")?;
            next.validate()?;
            bytes += size(&next)?;
        } else if decision.preview.is_some() {
            return Err("rejected canvas cannot have preview".into());
        }
        self.canvas_room(bytes)?;
        Ok(None)
    }

    pub(super) fn check_canvas_event(&self, e: &Event) -> Result<(), String> {
        let retry = match e.kind.as_str() {
            crate::TYPE_CANVAS_SAVE => self
                .check_canvas_save(e.canvas_save.as_deref().ok_or("missing canvas save")?)?
                .is_some(),
            crate::TYPE_CANVAS_PROPOSAL => self
                .check_canvas_proposal(
                    e.canvas_proposal
                        .as_deref()
                        .ok_or("missing canvas proposal")?,
                )?
                .is_some(),
            crate::TYPE_CANVAS_DECISION => self
                .check_canvas_decision(
                    e.canvas_decision
                        .as_deref()
                        .ok_or("missing canvas decision")?,
                )?
                .is_some(),
            _ => return Err("unknown canvas event".into()),
        };
        if retry {
            Err("duplicate canvas receipt event".into())
        } else {
            Ok(())
        }
    }

    pub(super) fn apply_canvas(&mut self, e: &Event) -> Result<(), String> {
        self.check_canvas_event(e)?;
        match e.kind.as_str() {
            crate::TYPE_CANVAS_SAVE => {
                let save = e.canvas_save.as_deref().expect("validated save");
                self.canvas.retained_bytes += size(save)? + size(&save.scene)?;
                self.canvas.scenes.push(save.scene.clone());
                self.canvas.saves.push(save.clone());
            }
            crate::TYPE_CANVAS_PROPOSAL => {
                let proposal = e.canvas_proposal.as_deref().expect("validated proposal");
                self.canvas.retained_bytes += size(proposal)? + 16;
                let normalized = CanvasProposal {
                    reason: proposal.reason.trim().into(),
                    ..proposal.clone()
                };
                self.canvas.proposals.push(normalized);
            }
            crate::TYPE_CANVAS_DECISION => {
                let decision = e.canvas_decision.as_deref().expect("validated decision");
                self.canvas.retained_bytes += size(decision)?;
                let proposal = self
                    .canvas
                    .proposals
                    .iter_mut()
                    .find(|p| p.request == decision.proposal)
                    .expect("validated proposal");
                proposal.decision = Some(decision.decision);
                if decision.decision == CanvasDecisionKind::Accept {
                    let scene = self
                        .canvas
                        .scenes
                        .iter()
                        .rev()
                        .find(|s| s.id == proposal.scene)
                        .expect("validated scene");
                    let mut next = scene
                        .append_additions(&proposal.additions)
                        .expect("validated additions");
                    next.revision += 1;
                    next.preview = decision.preview.clone().expect("validated preview");
                    self.canvas.retained_bytes += size(&next)?;
                    self.canvas.scenes.push(next);
                }
                self.canvas.decisions.push(decision.clone());
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn event(s: &State, kind: &str, key: &str, value: Value) -> Event {
        let mut v = json!({"seq":s.last_seq + 1,"time":"2026-01-01T00:00:00Z","type":kind});
        v[key] = value;
        serde_json::from_value(v).unwrap()
    }
    fn apply(s: &mut State, kind: &str, key: &str, value: Value) {
        s.apply(&event(s, kind, key, value)).unwrap();
    }
    fn mark(id: char) -> Value {
        json!({"id":id.to_string().repeat(32),"color":"black","mark":{"line":{"start":{"x":1,"y":1},"end":{"x":5,"y":5},"width":2}}})
    }
    fn setup() -> (State, Value) {
        let mut s = State::default();
        apply(&mut s, "session", "session", json!({"id":"a".repeat(32)}));
        let scene = json!({"schema":1,"id":"b".repeat(32),"name":"scene","width":100,"height":100,"revision":1,"marks":[mark('c')],"preview":{"ref":"d".repeat(64),"mime":"image/png","width":100,"height":100}});
        let save = json!({"operation":"e".repeat(32),"expected_revision":0,"scene":scene});
        apply(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", save.clone());
        (s, save)
    }
    fn input() -> Value {
        json!({"id":"f".repeat(32),"text":"add", "mode":"queue", "canvas":{"scene":"b".repeat(32),"revision":1,"selected":["c".repeat(32)]}})
    }
    fn proposal() -> Value {
        json!({"request":"f".repeat(32),"scene":"b".repeat(32),"revision":1,"selected":["c".repeat(32)],"additions":[mark('1')],"reason":"add", "decision":null})
    }
    fn refuse(s: &mut State, kind: &str, key: &str, value: Value) {
        let before = s.clone();
        assert!(s.apply(&event(s, kind, key, value)).is_err());
        assert_eq!(*s, before);
    }
    fn deliver(s: &mut State) {
        apply(s, "input", "input", input());
        apply(s, "turn.start", "turn_start", json!({"id":"turn"}));
        apply(
            s,
            "message",
            "message",
            json!({"role":"user","input":"f".repeat(32)}),
        );
    }
    #[test]
    fn canvas_atomic_accept_replay_and_identity() {
        let (mut s, save) = setup();
        let mut replay = s.clone();
        let saved: CanvasSave = serde_json::from_value(save.clone()).unwrap();
        assert!(s.check_canvas_save(&saved).unwrap().is_some());
        let mut conflict = save.clone();
        conflict["scene"]["name"] = json!("other");
        refuse(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", conflict);
        deliver(&mut s);
        deliver(&mut replay);
        let p = proposal();
        apply(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            p.clone(),
        );
        apply(
            &mut replay,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            p.clone(),
        );
        let candidate: CanvasProposal = serde_json::from_value(p.clone()).unwrap();
        assert!(s.check_canvas_proposal(&candidate).unwrap().is_some());
        let mut different = p;
        different["reason"] = json!("different");
        refuse(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            different,
        );
        let decision = json!({"operation":"2".repeat(32),"proposal":"f".repeat(32),"expected_revision":1,"decision":"accept","preview":{"ref":"3".repeat(64),"mime":"image/png","width":100,"height":100}});
        apply(
            &mut s,
            crate::TYPE_CANVAS_DECISION,
            "canvas_decision",
            decision.clone(),
        );
        apply(
            &mut replay,
            crate::TYPE_CANVAS_DECISION,
            "canvas_decision",
            decision.clone(),
        );
        assert_eq!(s, replay);
        assert_eq!(s.canvas.latest(&"b".repeat(32)).unwrap().marks.len(), 2);
        assert_eq!(s.canvas.scene(&"b".repeat(32), 1).unwrap().marks.len(), 1);
        let receipt: CanvasDecision = serde_json::from_value(decision).unwrap();
        assert!(s.check_canvas_decision(&receipt).unwrap().is_some());
        apply(&mut s, "close", "close", json!({}));
        assert!(s.check_canvas_decision(&receipt).is_err());
    }
    #[test]
    fn canvas_rejects_unconsumed_discarded_stale_and_unknown_schema() {
        let (mut s, save) = setup();
        let mut unknown = save;
        unknown["operation"] = json!("4".repeat(32));
        unknown["expected_revision"] = json!(1);
        unknown["scene"]["revision"] = json!(2);
        unknown["scene"]["schema"] = json!(99);
        refuse(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", unknown);
        let mut bad = input();
        bad["canvas"]["selected"] = json!([]);
        refuse(&mut s, "input", "input", bad);
        apply(&mut s, "input", "input", input());
        apply(&mut s, "turn.start", "turn_start", json!({"id":"turn"}));
        refuse(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );
        apply(
            &mut s,
            "discard",
            "discard",
            json!({"input":"f".repeat(32)}),
        );
        refuse(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );
        let (mut s, mut newer) = setup();
        deliver(&mut s);
        apply(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );
        newer["operation"] = json!("5".repeat(32));
        newer["expected_revision"] = json!(1);
        newer["scene"]["revision"] = json!(2);
        apply(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", newer);
        let mut d = json!({"operation":"6".repeat(32),"proposal":"f".repeat(32),"expected_revision":1,"decision":"accept","preview":{"ref":"3".repeat(64),"mime":"image/png","width":100,"height":100}});
        refuse(
            &mut s,
            crate::TYPE_CANVAS_DECISION,
            "canvas_decision",
            d.clone(),
        );
        d["decision"] = json!("reject");
        d["preview"] = Value::Null;
        apply(&mut s, crate::TYPE_CANVAS_DECISION, "canvas_decision", d);
        assert_eq!(s.canvas.latest(&"b".repeat(32)).unwrap().revision, 2);
    }
    #[test]
    fn canvas_interruption_and_fork_make_requests_nonactionable() {
        let (mut s, _) = setup();
        deliver(&mut s);
        apply(
            &mut s,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"interrupted"}),
        );
        refuse(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );
        apply(&mut s, "turn.start", "turn_start", json!({"id":"turn"}));
        refuse(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );

        let (mut s, _) = setup();
        deliver(&mut s);
        apply(
            &mut s,
            crate::TYPE_CANVAS_PROPOSAL,
            "canvas_proposal",
            proposal(),
        );
        apply(
            &mut s,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"done"}),
        );
        s.session.fork = Some(crate::Fork {
            session: "9".repeat(32),
            seq: 1,
        });
        apply(
            &mut s,
            "fork.origin",
            "fork_origin",
            json!({"session":"9".repeat(32),"seq":1,"title":"parent","fork_title":"child"}),
        );
        assert!(s.canvas_request(&"f".repeat(32)).unwrap().inherited);
        let reject = json!({"operation":"6".repeat(32),"proposal":"f".repeat(32),"expected_revision":1,"decision":"reject","preview":null});
        refuse(
            &mut s,
            crate::TYPE_CANVAS_DECISION,
            "canvas_decision",
            reject,
        );
    }

    #[test]
    fn canvas_authority_value_and_text_paths_agree() {
        let (s, save) = setup();
        let mut authority = crate::AuthoritativeState::default();
        let mut text_authority = authority.clone();
        let session = event(
            &State::default(),
            "session",
            "session",
            json!({"id":"a".repeat(32)}),
        );
        let save_event = event(
            &{
                let mut state = State::default();
                state.apply(&session).unwrap();
                state
            },
            crate::TYPE_CANVAS_SAVE,
            "canvas_save",
            save,
        );
        for e in [session, save_event] {
            let raw = serde_json::to_value(&e).unwrap();
            let text = serde_json::to_string(&raw).unwrap();
            authority.apply(&raw).unwrap();
            text_authority
                .apply_text(&text, &bytes::Bytes::copy_from_slice(text.as_bytes()))
                .unwrap();
        }
        assert_eq!(authority, text_authority);
        assert_eq!(authority.view.canvas, s.canvas);
        let mut invalid = event(
            &s,
            crate::TYPE_CANVAS_SAVE,
            "canvas_save",
            json!({"operation":"4".repeat(32),"expected_revision":1,"scene":s.canvas.scenes[0]}),
        );
        invalid.canvas_save.as_mut().unwrap().scene.schema = 99;
        let raw = serde_json::to_value(invalid).unwrap();
        let before = authority.clone();
        assert!(authority.apply(&raw).is_err());
        assert_eq!(authority, before);
    }
    #[test]
    fn canvas_limits_preserve_existing_history() {
        let (mut s, initial) = setup();
        for i in 2..=128 {
            let mut save = initial.clone();
            save["operation"] = json!(format!("{i:032x}"));
            save["expected_revision"] = json!(i - 1);
            save["scene"]["revision"] = json!(i);
            apply(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", save);
        }
        let mut too_many = initial.clone();
        too_many["operation"] = json!("8".repeat(32));
        too_many["expected_revision"] = json!(128);
        too_many["scene"]["revision"] = json!(129);
        refuse(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", too_many);
        assert_eq!(s.canvas.latest(&"b".repeat(32)).unwrap().revision, 128);

        let (mut s, initial) = setup();
        for i in 0..7 {
            let mut save = initial.clone();
            save["operation"] = json!(format!("{:032x}", i + 100));
            save["scene"]["id"] = json!(format!("{:032x}", i + 200));
            apply(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", save);
        }
        let mut ninth = initial.clone();
        ninth["operation"] = json!(format!("{:032x}", 999));
        ninth["scene"]["id"] = json!(format!("{:032x}", 998));
        refuse(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", ninth);

        let (mut s, _) = setup();
        for i in 0..32 {
            let mut request = input();
            request["id"] = json!(format!("{i:032x}"));
            apply(&mut s, "input", "input", request);
        }
        let mut request = input();
        request["id"] = json!(format!("{:032x}", 32));
        refuse(&mut s, "input", "input", request);
        assert_eq!(s.canvas.requests.len(), 32);

        let (mut s, mut save) = setup();
        s.canvas.retained_bytes = MAX_BYTES;
        save["operation"] = json!("8".repeat(32));
        save["expected_revision"] = json!(1);
        save["scene"]["revision"] = json!(2);
        refuse(&mut s, crate::TYPE_CANVAS_SAVE, "canvas_save", save);
    }
}
