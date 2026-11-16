//! private first embedding: fixed actual Memory, two worker-owned inventories.

mod app;
mod rig;
mod source;

use crate::machine_ownership::support;

use rig::Window;

#[tokio::test(flavor = "current_thread")]
async fn actual_memory_stays_fixed_between_two_worker_built_inventories() {
    let mut counts = Vec::new();
    for rows in [1_000, 10_000] {
        let mut w = Window::start(rows, 32.0, 2.0).await;
        w.until(|app| app.panel.snap().listed && app.panel.snap().suggestions.len() == 1)
            .await;
        assert_eq!(w.app().panel.snap().rows.len(), 2);
        counts.push(w.script.handler().geometry().len());
        eprintln!(
            "embedding rows_each={rows} nodes={} probes={:?} inline={}",
            w.script.handler().geometry().len(),
            w.app().probes,
            w.app().inline
        );
        assert!(w.label("First fixed fact"));
        assert!(w.label("Second fixed fact"));
        w.inventory(0, u64::from(rows), 0.5, 20.0);
        w.until_inventory(0).await;
        assert!(
            w.inventory_text(0)
                .iter()
                .any(|t| t.contains(&format!("row {rows} ")))
        );
        assert_eq!(
            w.app_mut()
                .page
                .as_mut()
                .unwrap()
                .surface(0)
                .unwrap()
                .content_extent(),
            f64::from(rows) * 32.0
        );
        w.inventory(1, 1, 0.5, 20.0);
        w.until_inventory(1).await;
        assert!(
            w.inventory_text(1)
                .iter()
                .any(|t| t.contains("inventory 1 row 1 "))
        );
        w.close().await;
    }
    assert_eq!(
        counts[0], counts[1],
        "fixed actual Memory, independent of inventory N"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn remember_and_edit_allow_text_immediately_before_enter() {
    for remember in [true, false] {
        let mut w = Window::start(10_000, 32.0, 2.0).await;
        if remember {
            w.click_label("Remember something");
        } else {
            w.click_label("First fixed fact");
        }
        assert!(
            w.app().panel.edit.is_some(),
            "the actual control opened its editor"
        );
        assert!(w.script.window(w.id).unwrap().frame_requested());
        assert!(w.frame(), "Memory requested its changed shape");
        assert!(w.script.window(w.id).unwrap().frame_requested());
        assert!(w.frame(), "commit resolves the requested editor focus");
        assert!(w.app().presented.is_some());
        w.pin_field();
        // the post-show revision must permit text immediately before Enter.
        w.script.send(
            w.id,
            ev_host::Event::Text(
                ev_host::TextEvent::Commit(if remember { "saved" } else { " saved" }.into()),
                ev_host::Time::default(),
            ),
        );
        w.enter();
        let draft = w.app().panel.edit.as_ref().unwrap().state.text().to_owned();
        let write = w.world.write().await;
        match &write.request {
            ev_live::MemoryRequest::Add(fact) => {
                assert!(remember);
                assert_eq!(fact.text, draft);
            }
            ev_live::MemoryRequest::Change { id, change } => {
                assert!(!remember);
                assert_eq!(id, "first");
                assert_eq!(change.text.as_deref(), Some(draft.as_str()));
            }
            other => panic!("unexpected Save request {other:?}"),
        }
        assert!(
            !w.label("Saving"),
            "track happened after the committed input frame"
        );
        assert!(w.script.wake_pending());
        assert!(w.frame());
        assert!(w.label("Saving"), "track's captured Waker must paint busy");
        assert!(w.app().panel.edit.as_ref().unwrap().saving);
        w.enter();
        assert_eq!(w.world.count(), 1, "busy editor does not submit twice");
        write
            .answer
            .send(Ok(ev_live::MemoryAnswer::Fact(std::sync::Arc::new(
                source::fact(if remember { "new" } else { "first" }, &draft),
            ))))
            .unwrap();
        w.answer_consumed().await;
        assert!(w.app().panel.edit.is_none());
        assert!(!w.label("Saving"));
        assert!(w.label(&draft));
        w.close().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn track_wake_alone_paints_saving_before_the_held_write_can_answer() {
    for remember in [true, false] {
        let mut w = Window::start_memory().await;
        // no invisible inventory has scheduled work in this viewport.
        w.click_label(if remember {
            "Remember something"
        } else {
            "First fixed fact"
        });
        assert!(w.frame());
        assert!(w.frame());
        assert!(w.app().presented.is_some());
        w.type_text(if remember { "quiet save" } else { " changed" });
        if w.script.window(w.id).unwrap().frame_requested() {
            assert!(w.frame());
        }
        assert!(!w.script.window(w.id).unwrap().frame_requested());
        let before = w
            .harness
            .trace
            .events()
            .iter()
            .filter(|e| **e == support::Event::WakePosted)
            .count();
        w.enter();
        let write = w.world.write().await;
        assert!(!w.label("Saving"));
        assert!(
            !w.script.window(w.id).unwrap().frame_requested(),
            "the input frame did not request another frame"
        );
        assert!(
            !w.harness
                .trace
                .events()
                .iter()
                .any(|e| matches!(e, support::Event::PrepareEntered(_))),
            "both inventories stayed clipped; no unrelated Pool wakes"
        );
        let after = w
            .harness
            .trace
            .events()
            .iter()
            .filter(|e| **e == support::Event::WakePosted)
            .count();
        assert_eq!(after, before + 1, "track posted the sole new wake");
        assert!(w.script.wake_pending());
        assert!(w.frame());
        assert!(w.label("Saving"));
        w.enter();
        assert_eq!(w.app().sent, 1);
        assert_eq!(w.world.count(), 1);
        write
            .answer
            .send(Ok(ev_live::MemoryAnswer::Fact(std::sync::Arc::new(
                source::fact(if remember { "new" } else { "first" }, "quiet saved fact"),
            ))))
            .unwrap();
        w.answer_consumed().await;
        assert!(w.app().panel.edit.is_none());
        w.close().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn adoption_in_the_enter_frame_rejects_a_moved_or_clipped_save() {
    for height in [32.0, 2048.0] {
        let mut w = Window::start(1_000, 32.0, 2.0).await;
        w.open_editor(true);
        w.type_text("keep this draft");
        w.inventory(0, 1_000, 0.5, 20.0);
        assert!(w.app().presented.is_some());
        let e = w.app().panel.edit.as_ref().unwrap();
        let draft = e.state.text().to_owned();
        let generation = e.generation;
        w.app_mut()
            .page
            .as_mut()
            .unwrap()
            .surface(0)
            .unwrap()
            .set_external_offset(0.0);
        let desc = w.candidate(1_001, height, 0.0).await;
        w.enter();
        assert_eq!(w.app().page.as_ref().unwrap().tag(), Some(desc));
        assert_eq!(
            w.app_mut()
                .page
                .as_mut()
                .unwrap()
                .surface(0)
                .unwrap()
                .presented_rect(1_000)
                .unwrap()
                .y
                + 0.5,
            20.0,
            "inventory bottom is not page tail"
        );
        w.reject_painted(&draft, generation);
        w.close().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_report_is_rejected_against_the_presented_pre_sync_context() {
    let mut w = Window::start(10_000, 32.0, 2.0).await;
    w.open_editor(false);
    w.pin_field();
    w.type_text(" changed");
    let e = w.app().panel.edit.as_ref().unwrap();
    let draft = e.state.text().to_owned();
    let generation = e.generation;
    w.change_report_before_consumption().await;
    w.enter();
    w.reject_painted(&draft, generation);
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn reopening_a_watch_rejects_the_old_presented_intent_while_binding_is_held() {
    let mut w = Window::start(1_000, 32.0, 2.0).await;
    w.open_editor(true);
    w.type_text("retained watch draft");
    w.pin_field();
    let e = w.app().panel.edit.as_ref().unwrap();
    let draft = e.state.text().to_owned();
    let generation = e.generation;
    let app = w.app_mut();
    app.panel.leave();
    app.epoch += 1;
    app.panel.show_scope(&app.hub, &app.scope);
    let binding = w.world.binding().await;
    w.enter();
    w.reject_painted(&draft, generation);
    drop(binding); // failed verification/cancellation still sends no Save.
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_unconsumed_height_answer_moves_memory_before_save_validation() {
    for extra in [96.0, 1024.0] {
        let mut w = Window::start(1_000, 32.0, 2.0).await;
        w.open_editor(true);
        w.type_text("height keeps draft");
        w.inventory(0, 1_000, 0.5, 20.0);
        let serial = w.app().descriptor.serial + 1;
        w.app_mut().budget = std::time::Duration::ZERO;
        w.harness.hold_selected(serial, 1_001);
        w.candidate(1_001, 32.0, extra).await;
        w.request();
        assert!(w.frame());
        w.harness
            .trace
            .event(support::Event::PrepareHeld(serial, 1_001))
            .await;
        // consume every earlier answer while the selected measured row is held.
        w.request();
        assert!(w.frame());
        assert!(w.app().presented.is_some());
        let e = w.app().panel.edit.as_ref().unwrap();
        let draft = e.state.text().to_owned();
        let generation = e.generation;
        w.harness.release_selected();
        w.harness.trace.until(|events| {
            let ready=events.iter().rposition(|e|*e==support::Event::PoolReady);
            let prepared=events.iter().position(|e|matches!(e,support::Event::Prepared {serial:got,row:1_001,..} if *got==serial));
            prepared.zip(ready).is_some_and(|(p,r)|p<r)
        }).await;
        // no wake frame before Enter: work must absorb the held answer here.
        w.enter();
        w.reject_painted(&draft, generation);
        w.close().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn bounded_row_and_memory_anchors_keep_half_points_above_two_to_the_24() {
    for scale in [1.0, 2.0] {
        let mut w = Window::start(10_000, 2048.0, scale).await;
        w.inventory(1, 10_000, 0.5, 20.0);
        w.until_inventory(1).await;
        let surface = w.app_mut().page.as_mut().unwrap().surface(1).unwrap();
        assert!(surface.content_extent() > 16_777_216.0);
        assert_eq!(surface.presented_rect(10_000).unwrap().y + 0.5, 20.0);
        w.open_editor(true);
        w.type_text("global fact");
        w.pin_field();
        let old = w.app().flow.offset();
        assert!(old > 16_777_216.0);
        let caret = w.script.window(w.id).unwrap().text_input().unwrap().rect;
        w.app_mut().title_height += 0.5;
        w.request();
        assert!(w.frame());
        assert_eq!(w.app().flow.offset(), old + 0.5);
        assert_eq!(
            w.script.window(w.id).unwrap().text_input().unwrap().rect,
            caret
        );
        let old = w.app().flow.offset();
        w.candidate(10_001, 2048.0, 0.0).await;
        w.enter();
        assert_eq!(w.app().flow.offset(), old + 2048.0);
        assert_eq!(
            w.script.window(w.id).unwrap().text_input().unwrap().rect,
            caret
        );
        let write = w.world.write().await;
        assert!(matches!(write.request, ev_live::MemoryRequest::Add(_)));
        write
            .answer
            .send(Ok(ev_live::MemoryAnswer::Fact(std::sync::Arc::new(
                source::fact("new", "global fact"),
            ))))
            .unwrap();
        w.answer_consumed().await;
        w.close().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn command_wheels_stay_inner_and_stale_width_atlas_and_clips_recover() {
    let mut w = Window::start(10_000, 32.0, 2.0).await;
    w.until(|a| a.command_drawn).await;
    let rect = w.script.handler().geometry().rect(w.app().command).unwrap();
    let point = ev_draw::geom::Point::new(rect.x + 10.0, rect.y + 10.0);
    let page = w.app().flow.offset();
    w.scroll(point, (-30.0, 0.0));
    assert_eq!(w.app().command_offset, [30.0, 0.0]);
    assert_eq!(w.app().flow.offset(), page);
    w.scroll(point, (0.0, -40.0));
    assert_eq!(w.app().command_offset, [30.0, 40.0]);
    assert_eq!(w.app().flow.offset(), page);
    w.scroll(point, (-10_000.0, -10_000.0));
    assert!(w.app().command_offset[0] > 30.0 && w.app().command_offset[0] < 1000.0);
    assert!(w.app().command_offset[1] > 40.0 && w.app().command_offset[1] <= 112.0);
    let inner = w.app().command_offset;
    w.harness.hold_build();
    rig::bump_epoch(&w.app().resources.atlas);
    w.scroll(point, (-1.0, -1.0));
    assert_eq!(
        w.app().command_offset,
        inner,
        "stale presented command does not apply old offsets"
    );
    assert!(!w.app().command_drawn);
    assert!(w.script.window(w.id).unwrap().frame_requested());
    let serial = w.app().descriptor.serial;
    w.harness.release_build();
    w.harness.result(serial).await;
    w.until(|a| a.command_drawn).await;
    w.harness.hold_build();
    w.app_mut().width = 239.5;
    w.request();
    assert!(w.frame());
    assert!(!w.app().command_drawn);
    let serial = w.app().descriptor.serial;
    w.harness.release_build();
    w.harness.result(serial).await;
    w.until(|a| a.command_drawn).await;
    let width = w.app().descriptor.width;
    assert!(
        w.harness
            .trace
            .events()
            .iter()
            .any(|e| matches!(e,support::Event::Prepared {width:got,..} if *got==width))
    );
    let inner = w.app().command_offset;
    let page = w.app().flow.offset();
    w.scroll(ev_draw::geom::Point::new(10.0, 10.0), (0.0, -10.0));
    assert_eq!(
        w.app().flow.offset(),
        page + 10.0,
        "outside command, root consumes wheel once"
    );
    assert_eq!(w.app().command_offset, inner);
    w.app_mut().bump_at_paint = true;
    w.request();
    assert!(w.frame());
    assert!(!w.app().command_drawn);
    assert_eq!(w.app().placed, [false; 2]);
    assert!(w.script.window(w.id).unwrap().frame_requested());
    w.until(|a| a.command_drawn && a.placed == [true; 2]).await;
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_worker_retains_actual_rows_and_a_refused_save_retains_the_draft() {
    let mut w = Window::start(1_000, 32.0, 2.0).await;
    let tag = w.app().page.as_ref().unwrap().tag();
    w.harness.fail_service();
    w.harness.trace.event(support::Event::Failed).await;
    w.until(|a| a.notice.is_some()).await;
    assert_eq!(w.app().page.as_ref().unwrap().tag(), tag);
    assert!(w.label("Inventory build failed"));
    w.open_editor(false);
    w.type_text(" refused");
    w.pin_field();
    let draft = w.app().panel.edit.as_ref().unwrap().state.text().to_owned();
    w.enter();
    let write = w.world.write().await;
    assert!(w.script.wake_pending());
    assert!(w.frame());
    assert!(w.label("Saving"));
    write
        .answer
        .send(Err(ev_live::RequestError::new("fixture refused")))
        .unwrap();
    w.answer_consumed().await;
    let e = w.app().panel.edit.as_ref().unwrap();
    assert_eq!(e.state.text(), draft);
    assert!(!e.saving);
    assert!(w.label("fixture refused"));
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn the_actual_memory_editor_keeps_history_and_host_composition_across_adoption() {
    let mut w = Window::start(10_000, 32.0, 2.0).await;
    w.open_editor(false);
    w.type_text(" kept");
    w.pin_field();
    let typed = w.app().panel.edit.as_ref().unwrap().state.text().to_owned();
    let field = w.app().presented.as_ref().unwrap().field;
    w.candidate(10_001, 2048.0, 0.0).await;
    w.request();
    assert!(w.frame());
    w.history(false);
    assert_eq!(
        w.app().panel.edit.as_ref().unwrap().state.text(),
        "First fixed fact"
    );
    w.history(true);
    assert_eq!(w.app().panel.edit.as_ref().unwrap().state.text(), typed);
    w.script.send(
        w.id,
        ev_host::Event::Text(
            ev_host::TextEvent::Compose {
                text: "IME".into(),
                selection: (1, 1),
                replacement: None,
            },
            ev_host::Time::default(),
        ),
    );
    assert!(w.frame());
    let composition = w.app().panel.edit.as_ref().unwrap().state.composition();
    assert!(composition.is_some());
    let host = w.script.window(w.id).unwrap().text_input().unwrap().clone();
    w.pin_field();
    w.candidate(10_002, 2048.0, 0.0).await;
    w.request();
    assert!(w.frame());
    assert_eq!(w.app().focus, Some(field));
    assert_eq!(
        w.app().panel.edit.as_ref().unwrap().state.composition(),
        composition
    );
    assert_eq!(w.script.window(w.id).unwrap().text_input().unwrap(), &host);
    assert_eq!(w.world.count(), 0);
    assert_eq!(w.app().sent, 0);
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn command_pending_or_failed_height_request_keeps_live_content_usable() {
    let mut w = Window::start_command().await;
    w.request();
    assert!(w.frame()); // isolate this case from initial measurement.
    w.until(|a| a.command_drawn && a.page.as_ref().unwrap().tag() == Some(a.descriptor))
        .await;
    let mut desc = w.app().descriptor;
    desc.serial += 1;
    desc.rows += 1;
    desc.fault = support::Fault::Before;
    let live = w.app().page.as_ref().unwrap().tag();
    w.harness.hold_build();
    w.app_mut().descriptor = desc;
    w.harness.submit(desc);
    w.harness
        .trace
        .event(support::Event::Started(desc.serial))
        .await;
    let rect = w.script.handler().geometry().rect(w.app().command).unwrap();
    w.scroll(
        ev_draw::geom::Point::new(rect.x + 10.0, rect.y + 10.0),
        (-30.0, 0.0),
    );
    assert_eq!(
        w.app().command_offset[0],
        30.0,
        "pending descriptor must not disable actual live content"
    );
    w.harness.release_build();
    w.harness.trace.event(support::Event::Failed).await;
    w.until(|a| a.notice.is_some() && a.command_drawn).await;
    assert_eq!(w.app().page.as_ref().unwrap().tag(), live);
    let rect = w.script.handler().geometry().rect(w.app().command).unwrap();
    w.scroll(
        ev_draw::geom::Point::new(rect.x + 10.0, rect.y + 10.0),
        (0.0, -40.0),
    );
    assert_eq!(w.app().command_offset, [30.0, 40.0]);
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn terminal_width_failure_hides_stale_command_without_futile_recovery_frames() {
    let mut w = Window::start_command().await;
    w.click_label("First fixed fact");
    assert!(w.frame());
    assert!(w.frame());
    w.type_text(" kept");
    w.pin_field();
    let draft = w.app().panel.edit.as_ref().unwrap().state.text().to_owned();
    let live = w.app().page.as_ref().unwrap().tag();
    let mut desc = w.app().descriptor;
    desc.serial += 1;
    desc.width = 239.5_f32.to_bits();
    desc.fault = support::Fault::Before;
    w.harness.hold_build();
    w.app_mut().descriptor = desc;
    w.app_mut().width = 239.5;
    w.harness.submit(desc);
    w.harness
        .trace
        .event(support::Event::Started(desc.serial))
        .await;
    w.request();
    assert!(w.frame());
    w.harness.release_build();
    w.harness.trace.event(support::Event::Failed).await;
    w.until(|a| a.notice.is_some() && !a.command_drawn && a.needs_frame == [false; 2])
        .await;
    if w.script.window(w.id).unwrap().frame_requested() {
        assert!(w.frame());
    }
    assert!(
        !w.script.window(w.id).unwrap().frame_requested(),
        "terminal owner cannot satisfy another command rebuild"
    );
    assert!(!w.frame(), "idle after the one bounded UI reconciliation");
    assert_eq!(w.app().page.as_ref().unwrap().tag(), live);
    assert_eq!(w.app().panel.edit.as_ref().unwrap().state.text(), draft);
    assert!(
        !w.harness
            .trace
            .events()
            .iter()
            .any(|e| matches!(e, support::Event::PrepareEntered(_))),
        "clipped inventories create no unrelated Pool wake"
    );
    assert!(w.label("Inventory build failed"));
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn command_admission_waits_for_its_own_measured_revision_geometry() {
    let mut w = Window::start_command().await;
    w.request();
    assert!(w.frame()); // isolate this case from initial measurement.
    w.until(|a| a.command_drawn && a.page.as_ref().unwrap().tag() == Some(a.descriptor))
        .await;
    w.harness
        .trace
        .until(|_| w.harness.normal_slot_available())
        .await;
    let mut desc = w.app().descriptor;
    desc.serial += 1;
    desc.command_revision = 1000;
    w.harness.hold_retire();
    w.app_mut().descriptor = desc;
    w.harness.submit(desc);
    w.harness.result(desc.serial).await;
    w.request();
    assert!(w.frame());
    assert_eq!(w.app().page.as_ref().unwrap().tag(), Some(desc));
    assert!(
        !w.app().command_drawn,
        "build measured the old command revision"
    );
    assert!(w.script.window(w.id).unwrap().frame_requested());
    // R0 credit is held; geometry reconciliation cannot depend on its wake.
    assert!(w.frame());
    assert!(w.app().command_drawn);
    let command = w.app().page.as_ref().unwrap().command().unwrap();
    let text: String = command
        .chunk
        .texts()
        .iter()
        .flat_map(|t| t.shaped.glyphs())
        .filter_map(|g| char::from_u32(g.glyph))
        .collect();
    assert_eq!(text.matches("revision 1000: cargo test").count(), 16);
    let width = w
        .script
        .handler()
        .geometry()
        .rect(w.app().command_content)
        .unwrap()
        .w;
    assert_eq!(width, (command.size.w * 2.0).round() / 2.0);
    w.harness.release_retire();
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn command_initial_admission_requests_geometry_without_unrelated_pool_wakes() {
    let mut w = Window::start_command().await;
    assert!(w.app().page.as_ref().unwrap().tag().is_some());
    assert!(
        !w.app().command_drawn,
        "initial build measured no owned command"
    );
    assert!(
        !w.harness
            .trace
            .events()
            .iter()
            .any(|e| matches!(e, support::Event::PrepareEntered(_)))
    );
    assert!(
        w.script.window(w.id).unwrap().frame_requested(),
        "admitted command must request its own geometry"
    );
    assert!(w.frame());
    assert!(w.app().command_drawn);
    assert!(!w.script.window(w.id).unwrap().frame_requested());
    assert!(
        !w.frame(),
        "unchanged current command rests after its own geometry frame"
    );
    w.close().await;
}

async fn presented_save_before_drain() -> (Window, String, u64) {
    let mut w = Window::start_command().await;
    w.open_editor(false);
    w.type_text(" post-show draft");
    w.pin_field();
    let edit = w.app().panel.edit.as_ref().unwrap();
    let draft = edit.state.text().to_owned();
    let generation = edit.generation;
    w.queue_enter();
    assert!(w.present_frame());
    assert_eq!(
        w.app().sent,
        0,
        "post-frame drain is held after the actual Enter frame"
    );
    assert!(!w.app().panel.edit.as_ref().unwrap().saving);
    (w, draft, generation)
}

#[tokio::test(flavor = "current_thread")]
async fn memory_dispatch_rejects_a_report_published_after_show_before_drain() {
    let (mut w, draft, generation) = presented_save_before_drain().await;
    let frames = w.script.frames_delivered(w.id);
    w.change_report_before_consumption().await;
    assert_eq!(
        w.script.frames_delivered(w.id),
        frames,
        "no UI frame consumes the late report"
    );
    assert!(w.app().panel.stale());
    w.finish_frame();
    w.reject_painted(&draft, generation);
    let notice = w
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label().starts_with("Save was not sent"))
        .unwrap()
        .rect();
    assert_eq!(
        notice.intersect(w.app().memory_clip.unwrap()),
        notice,
        "the rejection wake paints a visible unsent notice"
    );
    w.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn memory_dispatch_allows_the_same_presented_report_through_the_same_drain() {
    let (mut w, draft, _) = presented_save_before_drain().await;
    assert!(!w.app().panel.stale());
    w.finish_frame();
    assert_eq!(w.app().sent, 1);
    let write = w.world.write().await;
    assert!(
        matches!(&write.request,ev_live::MemoryRequest::Change {id,change} if id=="first" && change.text.as_deref()==Some(draft.as_str()))
    );
    assert!(w.script.wake_pending());
    assert!(w.frame());
    assert!(w.label("Saving"));
    write
        .answer
        .send(Ok(ev_live::MemoryAnswer::Fact(std::sync::Arc::new(
            source::fact("first", &draft),
        ))))
        .unwrap();
    w.answer_consumed().await;
    assert!(w.app().panel.edit.is_none());
    w.close().await;
}
