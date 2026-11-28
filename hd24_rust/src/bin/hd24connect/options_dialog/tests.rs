use super::*;

#[test]
fn sanitize_filename_format_removes_cpp_invalid_characters() {
    let filtered = sanitize_filename_format("<vol>?<s#>*|\"");
    assert_eq!(filtered, "<vol><s#>");
}

#[test]
fn sanitize_filename_format_caps_input_at_128_characters() {
    let filtered = sanitize_filename_format(&"x".repeat(200));
    assert_eq!(filtered.len(), 128);
}

#[test]
fn clamp_choice_handles_negative_and_out_of_range_values() {
    assert_eq!(clamp_choice(1, 0, 2), 1);
    assert_eq!(clamp_choice(-4, 2, 2), 2);
    assert_eq!(clamp_choice(9, 1, 3), 3);
}
