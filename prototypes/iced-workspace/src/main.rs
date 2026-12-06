mod chat;
mod projects;

use iced::{
    Border, Element, Fill, Font, Subscription, Task, Theme, clipboard, font, keyboard, system,
    theme,
    widget::{
        button, column, container, markdown, operation, pane_grid, pick_list, row, rule,
        scrollable, space, text, text_editor,
    },
    window,
};
use projects::Project;
use std::path::PathBuf;

const COMPOSER: &str = "composer";
const TRANSCRIPT: &str = "transcript";
const MAX_TRANSCRIPT_WIDTH: f32 = 760.0;

fn main() -> iced::Result {
    iced::application(Workspace::boot, Workspace::update, Workspace::view)
        .title("LoopDeck · Iced")
        .theme(|workspace: &Workspace| workspace.theme.clone())
        .subscription(Workspace::subscription)
        .window(window::Settings {
            size: iced::Size::new(1040.0, 720.0),
            min_size: Some(iced::Size::new(700.0, 480.0)),
            ..window::Settings::default()
        })
        .run()
}

#[derive(Clone, Copy)]
enum Pane {
    Sidebar,
    Conversation,
}

#[derive(Default)]
struct Conversation {
    thread_id: Option<String>,
    exchanges: Vec<Exchange>,
    pending: Option<Exchange>,
    draft: text_editor::Content,
}

struct Exchange {
    prompt: String,
    items: Vec<TurnItem>,
    error: Option<String>,
}

enum TurnItem {
    Text(ReplyPart),
    Tool(chat::ToolCall),
}

#[derive(Default)]
struct ReplyPart {
    id: String,
    text: String,
    markdown: markdown::Content,
}

impl Exchange {
    fn new(prompt: String) -> Self {
        Self {
            prompt,
            items: Vec::new(),
            error: None,
        }
    }

    fn update_reply(&mut self, id: String, text: String, completed: bool) {
        let index = self.items.iter().position(|item| match item {
            TurnItem::Text(part) => part.id == id,
            TurnItem::Tool(_) => false,
        });
        let part = if let Some(index) = index {
            &mut self.items[index]
        } else {
            self.items.push(TurnItem::Text(ReplyPart {
                id,
                ..ReplyPart::default()
            }));
            self.items
                .last_mut()
                .expect("The reply part was just added")
        };
        let TurnItem::Text(part) = part else {
            return;
        };

        if !completed {
            part.markdown.push_str(&text);
            part.text.push_str(&text);
        } else if let Some(tail) = text.strip_prefix(&part.text) {
            part.markdown.push_str(tail);
            part.text = text;
        } else {
            part.markdown = markdown::Content::parse(&text);
            part.text = text;
        }
    }

    fn update_tool(&mut self, mut tool: chat::ToolCall) {
        for item in &mut self.items {
            if let TurnItem::Tool(previous) = item
                && previous.id == tool.id
            {
                tool.detail = tool.detail.or_else(|| previous.detail.take());
                *previous = tool;
                return;
            }
        }
        self.items.push(TurnItem::Tool(tool));
    }

    fn finish_tools(&mut self) {
        for item in &mut self.items {
            if let TurnItem::Tool(tool) = item
                && tool.status == chat::ToolStatus::Running
            {
                tool.status = chat::ToolStatus::Unfinished;
            }
        }
    }

    fn has_reply(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, TurnItem::Text(part) if !part.text.trim().is_empty()))
    }

    fn reply_text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match item {
                TurnItem::Text(part) if !part.text.trim().is_empty() => Some(part.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl Conversation {
    fn title(&self) -> String {
        self.exchanges
            .first()
            .map(|exchange| &exchange.prompt)
            .or(self.pending.as_ref().map(|exchange| &exchange.prompt))
            .map(|prompt| {
                let label: String = prompt
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect();
                if label.len() < prompt.len() {
                    format!("{label}…")
                } else {
                    label
                }
            })
            .unwrap_or_else(|| "New chat".into())
    }
}

struct Workspace {
    panes: pane_grid::State<Pane>,
    projects: Vec<Project>,
    conversations: Vec<Vec<Conversation>>,
    selection: Option<(usize, usize)>,
    follow_transcript: bool,
    opening_folder: bool,
    notice: Option<String>,
    theme: Theme,
}

#[derive(Debug, Clone)]
enum Message {
    SelectProject(Project),
    Browse,
    FolderPicked(Option<PathBuf>),
    SelectChat(usize),
    NewChat,
    Resize(pane_grid::ResizeEvent),
    Appearance(theme::Mode),
    Edit(text_editor::Action),
    Send,
    TurnUpdate((usize, usize), chat::Update),
    FollowTranscript(bool),
    CopyReply(usize),
    OpenLink(String),
    LinkOpened(Result<(), String>),
    DismissNotice,
}

impl Workspace {
    fn boot() -> (Self, Task<Message>) {
        let (projects, notice) = match projects::registered() {
            Ok(projects) => (projects, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut workspace = Self {
            panes: pane_grid::State::with_configuration(pane_grid::Configuration::Split {
                axis: pane_grid::Axis::Vertical,
                ratio: 0.263,
                a: Box::new(pane_grid::Configuration::Pane(Pane::Sidebar)),
                b: Box::new(pane_grid::Configuration::Pane(Pane::Conversation)),
            }),
            conversations: (0..projects.len())
                .map(|_| vec![Conversation::default()])
                .collect(),
            selection: (!projects.is_empty()).then_some((0, 0)),
            projects,
            follow_transcript: true,
            opening_folder: false,
            notice,
            theme: Theme::Light,
        };

        if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
            workspace.open_project(path);
        } else if let Ok(path) = std::env::current_dir()
            && path.join(".git").exists()
        {
            workspace.open_project(path);
        }

        (workspace, system::theme().map(Message::Appearance))
    }

    fn open_project(&mut self, path: PathBuf) {
        match projects::open(&path) {
            Ok(project) => {
                let index = self
                    .projects
                    .iter()
                    .position(|item| item.path == project.path);
                let index = index.unwrap_or_else(|| {
                    self.projects.push(project);
                    self.conversations.push(vec![Conversation::default()]);
                    self.projects.len() - 1
                });
                self.selection = Some((index, self.conversations[index].len() - 1));
            }
            Err(error) => self.notice = Some(error),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            system::theme_changes().map(Message::Appearance),
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Character(key),
                    modifiers,
                    repeat: false,
                    ..
                }) if modifiers.command() => match key.as_str() {
                    "o" => Some(Message::Browse),
                    "n" => Some(Message::NewChat),
                    _ => None,
                },
                _ => None,
            }),
        ])
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectProject(project) => {
                if let Some(index) = self.projects.iter().position(|item| item == &project) {
                    self.selection = Some((index, self.conversations[index].len() - 1));
                    return self.focus_chat();
                }
            }
            Message::Browse if !self.opening_folder => {
                self.opening_folder = true;
                let mut dialog = rfd::AsyncFileDialog::new().set_title("Open project folder");
                if let Some((index, _)) = self.selection {
                    dialog = dialog.set_directory(&self.projects[index].path);
                }
                return Task::perform(
                    async move {
                        dialog
                            .pick_folder()
                            .await
                            .map(|folder| folder.path().to_owned())
                    },
                    Message::FolderPicked,
                );
            }
            Message::Browse => {}
            Message::FolderPicked(path) => {
                self.opening_folder = false;
                if let Some(path) = path {
                    self.open_project(path);
                    return self.focus_chat();
                }
            }
            Message::SelectChat(chat) => {
                if let Some((index, _)) = self.selection {
                    self.selection = Some((index, chat));
                    return self.focus_chat();
                }
            }
            Message::NewChat => {
                if let Some((project, _)) = self.selection {
                    let chats = &mut self.conversations[project];
                    if chats.last().is_some_and(|chat| {
                        chat.exchanges.is_empty() && chat.pending.is_none() && chat.draft.is_empty()
                    }) {
                        self.selection = Some((project, chats.len() - 1));
                    } else {
                        chats.push(Conversation::default());
                        self.selection = Some((project, chats.len() - 1));
                    }
                    return self.focus_chat();
                }
            }
            Message::Resize(event) => self.panes.resize(event.split, event.ratio),
            Message::Appearance(mode) => {
                self.theme = match mode {
                    theme::Mode::Dark => Theme::Dark,
                    _ => Theme::Light,
                };
            }
            Message::Edit(action) => {
                if let Some((project, chat)) = self.selection {
                    self.conversations[project][chat].draft.perform(action);
                }
            }
            Message::Send => return self.send(),
            Message::TurnUpdate(selection, update) => {
                self.update_turn(selection, update);
                if self.selection == Some(selection) && self.follow_transcript {
                    return operation::snap_to_end(TRANSCRIPT);
                }
            }
            Message::FollowTranscript(follow) => {
                let resume_following = follow && !self.follow_transcript;
                self.follow_transcript = follow;
                if resume_following {
                    return operation::snap_to_end(TRANSCRIPT);
                }
            }
            Message::CopyReply(exchange) => {
                if let Some((project, chat)) = self.selection
                    && let Some(exchange) =
                        self.conversations[project][chat].exchanges.get(exchange)
                {
                    return clipboard::write(exchange.reply_text());
                }
            }
            Message::OpenLink(link) => {
                if link.starts_with("https://") || link.starts_with("http://") {
                    return Task::perform(
                        async move {
                            let status = tokio::process::Command::new("/usr/bin/open")
                                .arg(link)
                                .status()
                                .await;
                            if status.is_ok_and(|status| status.success()) {
                                Ok(())
                            } else {
                                Err("Could not open the link.".to_owned())
                            }
                        },
                        Message::LinkOpened,
                    );
                }
                self.notice = Some("Only web links can be opened in the prototype.".into());
            }
            Message::LinkOpened(result) => {
                if let Err(error) = result {
                    self.notice = Some(error);
                }
            }
            Message::DismissNotice => self.notice = None,
        }

        Task::none()
    }

    fn focus_chat(&mut self) -> Task<Message> {
        self.follow_transcript = true;
        Task::batch([
            operation::focus(COMPOSER),
            operation::snap_to_end(TRANSCRIPT),
        ])
    }

    fn update_turn(&mut self, (project, index): (usize, usize), update: chat::Update) {
        let chat = &mut self.conversations[project][index];
        let Some(pending) = chat.pending.as_mut() else {
            return;
        };

        match update {
            chat::Update::Delta { item, text } => pending.update_reply(item, text, false),
            chat::Update::ItemCompleted { item, text } => pending.update_reply(item, text, true),
            chat::Update::Tool(tool) => pending.update_tool(tool),
            chat::Update::Finished(result) => {
                let mut exchange = chat.pending.take().expect("The turn is pending");
                exchange.finish_tools();
                match result {
                    Ok(thread) => {
                        chat.thread_id = Some(thread);
                        if !exchange.has_reply() {
                            exchange.error = Some("Codex finished without a text reply.".into());
                        }
                    }
                    Err(error) => exchange.error = Some(error),
                }
                chat.exchanges.push(exchange);
            }
        }
    }

    fn send(&mut self) -> Task<Message> {
        let Some(selection @ (project, index)) = self.selection else {
            return Task::none();
        };
        let chat = &mut self.conversations[project][index];
        let prompt = chat.draft.text().trim().to_owned();
        if prompt.is_empty() || chat.pending.is_some() {
            return Task::none();
        }

        let path = self.projects[project].path.clone();
        let thread = chat.thread_id.clone();
        chat.draft = text_editor::Content::new();
        chat.pending = Some(Exchange::new(prompt.clone()));

        let reply = Task::run(chat::ask(path, thread, prompt), move |update| {
            Message::TurnUpdate(selection, update)
        });
        Task::batch([self.focus_chat(), reply])
    }

    fn view(&self) -> Element<'_, Message> {
        let panes = pane_grid(&self.panes, |_, pane, _| {
            pane_grid::Content::new(match pane {
                Pane::Sidebar => self.sidebar(),
                Pane::Conversation => self.conversation(),
            })
        })
        .min_size(190)
        .spacing(1)
        .on_resize(6, Message::Resize);

        let mut layout = column![panes];
        if let Some(notice) = &self.notice {
            layout = layout.push(rule::horizontal(1)).push(
                row![
                    text(notice).size(13).width(Fill),
                    button(text("Dismiss").size(13))
                        .style(button::text)
                        .on_press(Message::DismissNotice),
                ]
                .spacing(12)
                .padding([5, 16])
                .align_y(iced::Center),
            );
        }
        layout.into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let mut heading = column![text("Project").size(13).font(semibold())].spacing(10);
        if let Some((project, _)) = self.selection {
            heading = heading.push(
                pick_list(
                    self.projects.as_slice(),
                    Some(&self.projects[project]),
                    Message::SelectProject,
                )
                .text_size(14)
                .padding(8)
                .width(Fill),
            );
        }
        heading = heading.push(
            button(text("Open Folder…").size(13))
                .style(button::secondary)
                .padding([7, 8])
                .on_press_maybe((!self.opening_folder).then_some(Message::Browse)),
        );

        let mut sidebar = column![heading].spacing(18).padding(16);
        if let Some((project, selected)) = self.selection {
            let mut chats = column![].spacing(3);
            for (index, chat) in self.conversations[project].iter().enumerate().rev() {
                let mut label = chat.title();
                if chat.pending.is_some() {
                    label.push_str("  ···");
                }
                chats = chats.push(
                    button(text(label).size(13).wrapping(text::Wrapping::WordOrGlyph))
                        .style(if index == selected {
                            button::secondary
                        } else {
                            button::text
                        })
                        .width(Fill)
                        .padding([8, 9])
                        .on_press(Message::SelectChat(index)),
                );
            }

            sidebar = sidebar.push(rule::horizontal(1)).push(
                column![
                    row![
                        text("Chats").size(13).font(semibold()).width(Fill),
                        button(text("New Chat").size(13))
                            .style(button::text)
                            .padding([4, 7])
                            .on_press(Message::NewChat)
                    ]
                    .align_y(iced::Center),
                    scrollable(chats).width(Fill).height(Fill)
                ]
                .spacing(7)
                .height(Fill),
            );
        }

        container(sidebar)
            .width(Fill)
            .height(Fill)
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                container::background(palette.background.weak.color)
                    .color(palette.background.weak.text)
            })
            .into()
    }

    fn conversation(&self) -> Element<'_, Message> {
        let Some((project, chat)) = self.selection else {
            return container(
                column![
                    text("Open a project").size(24).font(semibold()),
                    text("Choose a local folder to start chatting with Codex.").size(14),
                ]
                .spacing(10),
            )
            .center(Fill)
            .into();
        };

        let project_info = &self.projects[project];
        let chat = &self.conversations[project][chat];
        let header = column![
            text(&project_info.name).size(19).font(semibold()),
            text(project_info.path.display().to_string())
                .size(12)
                .wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(4)
        .padding([12, 22]);

        let mut messages = column![].width(Fill).spacing(20);
        if chat.exchanges.is_empty() && chat.pending.is_none() {
            messages = messages.push(
                column![
                    text("Ask Codex about this project")
                        .size(25)
                        .font(semibold()),
                    text("Codex can read files in this folder.").size(14),
                ]
                .spacing(8)
                .padding([17, 0]),
            );
        }
        for (index, exchange) in chat.exchanges.iter().enumerate() {
            messages = messages
                .push(prompt_block(&exchange.prompt))
                .push(self.reply(exchange, Some(index)));
        }
        if let Some(exchange) = &chat.pending {
            messages = messages
                .push(prompt_block(&exchange.prompt))
                .push(self.reply(exchange, None));
        }

        let transcript = scrollable(
            container(
                container(messages)
                    .max_width(MAX_TRANSCRIPT_WIDTH)
                    .width(Fill)
                    .padding([20, 24]),
            )
            .center_x(Fill),
        )
        .id(TRANSCRIPT)
        .width(Fill)
        .height(Fill)
        .on_scroll(|viewport| {
            Message::FollowTranscript(viewport.absolute_offset_reversed().y <= 32.0)
        });

        let editor = text_editor(&chat.draft)
            .id(COMPOSER)
            .height(76)
            .padding(11)
            .size(15)
            .placeholder("Message Codex")
            .on_action(Message::Edit)
            .key_binding(|event| {
                if matches!(event.status, text_editor::Status::Focused { .. })
                    && event.key == keyboard::Key::Named(keyboard::key::Named::Enter)
                    && event.modifiers.command()
                {
                    Some(text_editor::Binding::Custom(Message::Send))
                } else {
                    text_editor::Binding::from_key_press(event)
                }
            });

        let can_send = !chat.draft.text().trim().is_empty() && chat.pending.is_none();
        let composer = column![
            editor,
            row![
                text("⌘ Return to send").size(12),
                space::horizontal().width(Fill),
                button(text("Send").size(14))
                    .padding([7, 15])
                    .on_press_maybe(can_send.then_some(Message::Send)),
            ]
            .align_y(iced::Center)
        ]
        .spacing(7)
        .padding([12, 24])
        .width(Fill);

        column![
            header,
            rule::horizontal(1),
            transcript,
            rule::horizontal(1),
            container(container(composer).max_width(MAX_TRANSCRIPT_WIDTH)).center_x(Fill),
        ]
        .height(Fill)
        .into()
    }

    fn reply<'a>(&'a self, exchange: &'a Exchange, index: Option<usize>) -> Element<'a, Message> {
        let mut reply = column![].width(Fill).spacing(7);
        if !exchange.items.is_empty() {
            let mut heading = row![text("Codex").size(13).font(semibold()).width(Fill)]
                .height(24)
                .align_y(iced::Center);
            heading = match index {
                Some(index) if exchange.has_reply() => heading.push(
                    button(text("Copy reply").size(12))
                        .style(button::text)
                        .padding([4, 7])
                        .on_press(Message::CopyReply(index)),
                ),
                Some(_) => heading,
                None => {
                    let status = if exchange.items.iter().any(|item| {
                        matches!(item, TurnItem::Tool(tool) if tool.status == chat::ToolStatus::Running)
                    }) {
                        "Using tools…"
                    } else if exchange.has_reply() {
                        "Receiving reply…"
                    } else {
                        "Waiting for Codex…"
                    };
                    heading.push(text(status).size(12))
                }
            };
            reply = reply.push(heading);
            for item in &exchange.items {
                reply = reply.push(match item {
                    TurnItem::Text(part) => markdown::view(
                        part.markdown.items(),
                        markdown::Settings::with_text_size(15, &self.theme),
                    )
                    .map(Message::OpenLink),
                    TurnItem::Tool(tool) => tool_row(tool),
                });
            }
        } else if index.is_none() {
            reply = reply.push(text("Waiting for Codex…").size(14));
        }
        if let Some(error) = &exchange.error {
            reply = reply
                .push(
                    text("Couldn’t complete this turn")
                        .size(13)
                        .font(semibold()),
                )
                .push(text(error).size(14).wrapping(text::Wrapping::WordOrGlyph));
        }
        reply.into()
    }
}

fn tool_row(tool: &chat::ToolCall) -> Element<'_, Message> {
    let mut content = column![
        row![
            text(&tool.name)
                .size(13)
                .font(semibold())
                .wrapping(text::Wrapping::WordOrGlyph)
                .width(Fill),
            text(tool.status.label()).size(12),
        ]
        .spacing(12)
    ]
    .spacing(4);

    if let Some(detail) = &tool.detail {
        let mut preview: String = detail.chars().take(220).collect();
        if preview.len() < detail.len() {
            preview.push('…');
        }
        content = content.push(text(preview).size(12).wrapping(text::Wrapping::WordOrGlyph));
    }

    container(content)
        .width(Fill)
        .padding([7, 10])
        .style(|theme: &Theme| {
            let palette = theme.extended_palette();
            container::background(palette.background.weak.color)
                .color(palette.background.weak.text)
                .border(Border::default().rounded(5))
        })
        .into()
}

fn semibold() -> Font {
    Font {
        weight: font::Weight::Semibold,
        ..Font::DEFAULT
    }
}

fn prompt_block(prompt: &str) -> Element<'_, Message> {
    container(
        column![
            text("You").size(13).font(semibold()),
            text(prompt).size(15).wrapping(text::Wrapping::WordOrGlyph),
        ]
        .spacing(6),
    )
    .width(Fill)
    .padding([11, 14])
    .style(|theme: &Theme| {
        let palette = theme.extended_palette();
        container::background(palette.background.weak.color)
            .color(palette.background.weak.text)
            .border(Border::default().rounded(5))
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_completion_updates_the_existing_row_in_place() {
        let mut exchange = Exchange::new("Prompt".into());
        let mut tool = chat::ToolCall {
            id: "call".into(),
            name: "Shell command".into(),
            detail: Some("pwd".into()),
            status: chat::ToolStatus::Running,
        };
        exchange.update_tool(tool.clone());
        exchange.update_reply("reply".into(), "Answer".into(), true);
        tool.status = chat::ToolStatus::Done;
        tool.detail = None;
        exchange.update_tool(tool);
        exchange.finish_tools();

        assert!(matches!(
            exchange.items.as_slice(),
            [TurnItem::Tool(tool), TurnItem::Text(_)]
                if tool.status == chat::ToolStatus::Done && tool.detail.as_deref() == Some("pwd")
        ));
        assert_eq!(exchange.reply_text(), "Answer");
    }

    #[test]
    fn completed_items_reconcile_without_duplicating_streamed_text() {
        let mut exchange = Exchange::new("Prompt".into());
        exchange.update_reply("first".into(), "I’ll check.".into(), true);
        exchange.update_reply("second".into(), "**Hel".into(), false);
        exchange.update_reply("second".into(), "lo**".into(), false);
        assert_eq!(exchange.reply_text(), "I’ll check.\n\n**Hello**");

        exchange.update_reply("second".into(), "**Hello**.".into(), true);
        assert_eq!(exchange.reply_text(), "I’ll check.\n\n**Hello**.");

        exchange.update_reply("second".into(), "**Done**.".into(), true);
        assert_eq!(exchange.reply_text(), "I’ll check.\n\n**Done**.");
    }
}
