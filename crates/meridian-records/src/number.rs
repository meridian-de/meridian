//! Phone numbers told apart by their digits, as people write them with or
//! without a country code, spaces and dashes.

/// The digits of `number`.
pub fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// The last nine digits of `number`, which a number keeps whichever
/// country code or trunk prefix it is written with; `None` for a shorter
/// one, as an emergency or service number.
pub fn tail(number: &str) -> Option<String> {
    let digits = digits(number);
    let start = digits.len().checked_sub(9)?;
    Some(digits[start..].to_owned())
}

/// Whether two numbers are one: their digits alike, or their last nine.
pub fn same_number(one: &str, other: &str) -> bool {
    let (digits_one, digits_other) = (digits(one), digits(other));
    if digits_one.is_empty() || digits_other.is_empty() {
        return false;
    }
    digits_one == digits_other || tail(one).is_some_and(|tail_one| tail(other) == Some(tail_one))
}

#[cfg(test)]
mod tests {
    use super::same_number;

    #[test]
    fn numbers_are_one_with_or_without_their_country_code() {
        assert!(same_number("+44 20 7946 0001", "020 7946 0001"));
        assert!(same_number("(555) 010-2030", "5550102030"));
        assert!(same_number("112", "112"));
        assert!(!same_number("112", "911"));
        assert!(!same_number("", ""));
    }
}
