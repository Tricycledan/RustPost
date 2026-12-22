//! Instance policy for new post actions. Visibility, blocks and ownership are
//! still checked against the target in the writing transaction.

use crate::config::PostSettings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostAction {
    Like,
    Bookmark,
    Repost,
    Quote,
    Reply,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("{0}")]
pub struct DisabledAction(pub &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "All four independently configurable actions may be enabled at once."
)]
pub struct PostActions {
    likes: bool,
    bookmarks: bool,
    reposts: bool,
    replies: bool,
}

impl PostSettings {
    pub(crate) const fn actions(&self) -> PostActions {
        PostActions {
            likes: self.allow_likes,
            bookmarks: self.allow_bookmarks,
            reposts: self.allow_reposts,
            replies: self.allow_replies,
        }
    }
}

impl PostActions {
    /// Compatibility for public helpers that have no instance settings.
    pub const ALL: Self = Self {
        likes: true,
        bookmarks: true,
        reposts: true,
        replies: true,
    };

    pub const fn allows(self, action: PostAction) -> bool {
        match action {
            PostAction::Like => self.likes,
            PostAction::Bookmark => self.bookmarks,
            PostAction::Repost | PostAction::Quote => self.reposts,
            PostAction::Reply => self.replies,
        }
    }

    pub const fn require(self, action: PostAction) -> Result<(), DisabledAction> {
        if self.allows(action) {
            return Ok(());
        }
        Err(DisabledAction(match action {
            PostAction::Like => "New likes are disabled on this instance.",
            PostAction::Bookmark => "New bookmarks are disabled on this instance.",
            PostAction::Repost | PostAction::Quote => {
                "New reposts and quotes are disabled on this instance."
            }
            PostAction::Reply => "Replies are disabled on this instance.",
        }))
    }

    pub const fn check_reply(self, parent: Option<i64>) -> Result<(), DisabledAction> {
        if parent.is_some() {
            self.require(PostAction::Reply)
        } else {
            Ok(())
        }
    }
}
