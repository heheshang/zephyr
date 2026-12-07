use std::fmt::Display;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Task {
    pub content: String,
    pub status: TaskStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Copy)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

impl Task {
    pub fn new(content: String) -> Self {
        Self {
            content,
            status: TaskStatus::Pending,
        }
    }
}

impl Display for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            TaskStatus::Pending => write!(f, "[ ] {}", self.content),
            TaskStatus::InProgress => write!(f, "[>] **{}**", self.content),
            TaskStatus::Completed => write!(f, "[x] ~~{}~~", self.content),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_task_starts_as_pending() {
        // 新建的任务必须是「待办」。
        // 若默认是别的状态，计划清单里的第一个任务会被渲染成
        // 正在执行或已完成，模型据此判断进度就会出错。
        let task = Task::new("整理需求".to_owned());

        assert_eq!(task.content, "整理需求");
        assert_eq!(task.status, TaskStatus::Pending);
    }

    #[test]
    fn a_pending_task_renders_as_an_empty_checkbox() {
        // `[ ]` 前缀 + 纯文本。三个分支必须视觉上可区分，
        // 否则用户在终端里分不清哪些还没做。
        let task = Task::new("整理需求".to_owned());

        assert_eq!(task.to_string(), "[ ] 整理需求");
    }

    #[test]
    fn an_in_progress_task_renders_as_bold() {
        // 正在做的任务用 `**` 强调，并换成 `[>]` 标记。
        let task = Task {
            content: "整理需求".to_owned(),
            status: TaskStatus::InProgress,
        };

        assert_eq!(task.to_string(), "[>] **整理需求**");
    }

    #[test]
    fn a_completed_task_renders_as_struck_through() {
        // 已完成用删除线标记，表示"不用再看"。
        let task = Task {
            content: "整理需求".to_owned(),
            status: TaskStatus::Completed,
        };

        assert_eq!(task.to_string(), "[x] ~~整理需求~~");
    }

    #[test]
    fn the_three_states_render_differently() {
        // 三个分支必须产出三种不同文本。
        // 若两个分支撞车，用户无法从清单里看出进度。
        let content = "任务".to_owned();

        let pending = Task::new(content.clone()).to_string();
        let in_progress = Task {
            content: content.clone(),
            status: TaskStatus::InProgress,
        }
        .to_string();
        let completed = Task {
            content,
            status: TaskStatus::Completed,
        }
        .to_string();

        assert_ne!(pending, in_progress);
        assert_ne!(in_progress, completed);
        assert_ne!(pending, completed);
    }

    #[test]
    fn every_state_keeps_the_content_visible() {
        // 内容不能被标记吞掉——否则用户看不到到底是哪条任务。
        let content = "写文档";
        for status in [
            TaskStatus::Pending,
            TaskStatus::InProgress,
            TaskStatus::Completed,
        ] {
            let task = Task {
                content: content.to_owned(),
                status,
            };
            assert!(
                task.to_string().contains(content),
                "{status:?} 的渲染丢失了内容"
            );
        }
    }

    #[test]
    fn an_empty_content_still_renders_the_marker() {
        // 内容为空时也必须产出标记，不能返回空串——
        // 空行会让清单渲染多出一行空白。
        let task = Task::new(String::new());

        assert_eq!(task.to_string(), "[ ] ");
    }
}
