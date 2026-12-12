use queqiao_core::text::{tr, trf};

/// The requester is kept separate from translated prose. Never parse a device
/// name back out of an invitation or a translated sentence.
#[derive(Clone, Debug)]
pub struct ConsentRequest {
    pub device: String,
    pub account: Option<String>,
}
impl ConsentRequest {
    pub fn identity(&self) -> String {
        match &self.account {
            Some(user) => trf("Account  {name}", &[("name", user)]),
            None => tr("A device of your account").into(),
        }
    }
    pub fn title(&self) -> &'static str {
        if self.account.is_some() {
            tr("Queqiao  ·  Remote help")
        } else {
            tr("Queqiao  ·  Remote control")
        }
    }
}

pub(crate) fn countdown(left: std::time::Duration) -> String {
    let seconds = left.as_secs() + u64::from(left.subsec_nanos() != 0);
    trf(
        "Declining automatically in {seconds} s",
        &[("seconds", &seconds.to_string())],
    )
}
