# Composition-only guard acceptance supplement

Base ec93c021a82064f10998b30ec0ac86dad81fb5ae. Full final tested tree 47b6a25a5ef1ad8964acb006e3ffb4ee1cd0e27a. Test-only incremental patch SHA256 07384868e9ba4cb1d6cee4f9206dabf561d365048234a04ae98aa28f00dcbfb2 on previous tree 2f19dde21e7cb2453480c5c3d840bec6d642ddac. Production unchanged.

Open Goal editor on clean text "Ship the viewer", select all, send a Compose containing the exact original text: host input text is unchanged and marked range is (0,len). The actual Quit request must refuse, keep the exact owner and focused editor and mark. Explicit IME Commit with identical original text ends the composition; Escape the Details editor; fake-source marker proves no preceding save; actual subsequent Quit succeeds.

Red mutation removed only the composition predicate (dirty and saving branches remain). Actual host Quit was called, failing "Quit lost the active Details composition" (exit 101). Restore branch: 12/12 targeted passed. Move const declaration before statements for Clippy (no semantic change); full Details 62/62; strict XPS Clippy exit0. No Mac rerun required for extra test-only source.

The initial alternative CancelCompose fixture was preserved separately: it passed the actual Quit refusal, focused mark and unchanged text assertions, but the subsequent CancelCompose removes the text that replaced the selection. This is already intentional EV UI contract at pinned toolkit 2609f87, ime.rs::cancel and cancel_after_a_selection_keeps_it_deleted test; Undo restores selected text. It is not a #2251 defect or product change. Explicit Commit then Escape isolates the actual guard.
