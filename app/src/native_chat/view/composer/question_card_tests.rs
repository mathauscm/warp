use super::QuestionState;

#[test]
fn a_single_pick_settles_its_question_and_a_second_click_drops_it() {
    let mut state = QuestionState::new("r".to_owned(), 1);
    assert!(state.toggle(2, false));
    assert!(state.toggle(0, false));
    assert_eq!(state.selected, [vec![0]], "only one option stays picked");
    assert!(!state.toggle(0, false));
    assert!(!state.is_answered(0));
}

#[test]
fn multiple_picks_keep_the_options_order_and_the_question_on_screen() {
    let mut state = QuestionState::new("r".to_owned(), 1);
    assert!(!state.toggle(2, true));
    assert!(!state.toggle(0, true));
    assert_eq!(state.selected, [vec![0, 2]]);
}

#[test]
fn goes_through_the_unanswered_questions_and_back_to_skipped_ones() {
    let mut state = QuestionState::new("r".to_owned(), 3);
    assert_eq!(state.next_unanswered(), Some(1));
    state.active = 2;
    state.typed[2] = "outra coisa".to_owned();
    assert_eq!(state.next_unanswered(), Some(0));
    state.typed[0] = "  ".to_owned();
    assert!(!state.is_answered(0), "blank text isn't an answer");
    state.selected[0] = vec![1];
    state.selected[1] = vec![0];
    assert_eq!(state.next_unanswered(), None);
}
