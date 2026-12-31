use super::*;
use std::time::Duration;

#[test]
fn what_it_said_is_kept_as_far_as_it_was_heard() {
    let before = Instant::now();
    own::begins("The first sentence.", 0);
    assert_eq!(own_words(before).last().map(|own| own.to), Some(None));
    own::ends(None);
    own::begins("The second one is cut off here.", 0);
    own::ends(Some(0.4));
    let said: Vec<String> = own_words(before).into_iter().map(|own| own.text).collect();
    assert_eq!(said, ["The first sentence.", "The second"]);
    // Held there, it goes on with the rest.
    own::begins("The second one is cut off here.", "The second".len());
    own::ends(Some(0.8));
    assert_eq!(own_words(before).last().map(|own| own.text.clone()).as_deref(), Some(" one is cut"));
    std::thread::sleep(Duration::from_millis(5));
    assert!(own_words(Instant::now()).is_empty());
}

#[tokio::test]
async fn a_remark_while_the_mode_is_off_is_not_said() {
    assert!(!on() && !wants_remarks() && note().is_none());
    let still = Box::new(|| true);
    let said = remark(Remark { text: "He waves.".into(), about: "video".into(), answers: false, until: Instant::now() + Duration::from_secs(5), still });
    assert_eq!(said.await, Ok(false));
}

#[test]
fn a_message_is_known_as_spoken_beside_typed_words_and_without_its_first_sign() {
    assert!(!super::by_voice("open the webcam please"));
    super::spoke("/Open the webcam.");
    assert!(super::by_voice("Open the webcam."));
    assert!(super::by_voice("typed before\n\nOpen the webcam.\n\ntyped after"));
    assert!(!super::by_voice("something else"));
}
