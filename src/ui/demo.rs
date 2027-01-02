//! Mode démonstration, pour les captures d'écran : `rcstalk --demo [--dark] [--shots DOSSIER]`,
//! ou les images d'une vidéo de présentation : `rcstalk --demo --dark --video DOSSIER`.
//!
//! Noms, numéros (555-01xx, réservés à la fiction), messages et images fictifs, en anglais ;
//! aucune connexion au téléphone, aucun fichier de RCSTalk lu ou écrit. Avec `--shots`, chaque
//! vue est enregistrée en PNG (contenu des fenêtres, sans le cadre de Windows), puis RCSTalk
//! se ferme.

use std::path::{Path, PathBuf};

use chrono::{Days, NaiveTime};
use gmessages_proto::{
    ConversationType, Dimensions, MediaFormat, MessagePart, MessageStatus, Participant, PartContent, Preview, ReactionGroup,
};
use slint::LogicalSize;
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;

const LAKE: &[u8] = include_bytes!("../../demo/lake.jpg");
const GYM: &[u8] = include_bytes!("../../demo/gym.jpg");

const ME: &str = "me";

/// Réglages de la démonstration : jamais enregistrés (voir `Settings::save`).
pub fn settings(dark: bool, hide_from_taskbar: bool) -> Settings {
    Settings {
        theme: if dark { 2 } else { 1 },
        hide_from_taskbar,
        sound: false,
        taskbar_flash: false,
        seen_tray_hint: true,
        language: "en".into(),
        ..Settings::default()
    }
}

/// Faux téléphone : répond aux commandes de l'interface avec les données fictives.
pub fn spawn(mut rx: UnboundedReceiver<Cmd>) {
    std::thread::spawn(move || {
        while let Some(cmd) = rx.blocking_recv() {
            match cmd {
                Cmd::LoadMessages(id) => {
                    let msgs = messages(&id);
                    post(move |s| s.messages_loaded(&id, msgs, None));
                }
                Cmd::FetchImage { conv_id, key, media, scale } => {
                    let bytes = if media.media_id == "gym" { GYM } else { LAKE };
                    if let Some(t) = crate::media::thumbnail(bytes, scale) {
                        post(move |s| s.image_loaded(&conv_id, &key, t));
                    }
                }
                Cmd::LocalImage { conv_id, key, scale, .. } => {
                    if let Some(t) = crate::media::thumbnail(LAKE, scale) {
                        post(move |s| s.image_loaded(&conv_id, &key, t));
                    }
                }
                Cmd::Tidy { conv, op } => post(move |s| s.tidied(*conv, op)),
                Cmd::LoadContacts => post(|s| s.add_contacts(contacts(), true)),
                // Message qui ne part pas : pas de réponse.
                Cmd::Send { ref tmp_id, .. } if tmp_id == "demo" => {}
                Cmd::Send { tmp_id, conv, text, reply_to, .. } => {
                    let m = msg(&conv.id, &format!("sent-{}", Timestamp::now().as_micros()), ME, 0, 0, Some(&text), None);
                    let m = Message { timestamp: Timestamp::now(), tmp_id: Some(tmp_id), reply_to, ..m };
                    post(move |s| s.message_upserted(m, false));
                }
                _ => {}
            }
        }
    });
}

/// Remplit la liste ; avec `shots`, enchaîne les vues et les enregistre ; avec `video`, les
/// vues d'une vidéo de présentation (fonctions récentes comprises).
pub fn start(shots: Option<PathBuf>, video: Option<PathBuf>) {
    with(|s| {
        s.show_state("ready", "");
        // Une minute après le code de la banque : son bouton est dans la liste.
        s.clock = Some(at(0, 12, 5).as_micros());
        s.set_conversations(conversations());
        s.set_typing("daniel", true);
        s.main.window().set_size(LogicalSize::new(280.0, 560.0));
    });
    if let Some(dir) = video {
        return start_video(dir);
    }
    let Some(dir) = shots else { return };
    let _ = std::fs::create_dir_all(&dir);
    let steps: Vec<Box<dyn Fn(&mut State, &Path)>> = vec![
        Box::new(|s, d| shot(s.main.window(), d, "list")),
        Box::new(|s, _| {
            s.main.set_filter("em".into());
            s.main.global::<Prefs>().set_main_on_top(true);
            s.filter = "em".into();
            s.refresh_list();
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "list-search");
            s.main.set_filter("".into());
            s.main.global::<Prefs>().set_main_on_top(false);
            s.filter.clear();
            s.refresh_list();
        }),
        Box::new(|s, _| s.open_chat("emma")),
        Box::new(|s, d| shot(s.main.window(), d, "conversation")),
        // Réactions, réponse qui cite un message, trois pièces jointes dans un même message.
        Box::new(|s, _| {
            s.main.set_view("list".into());
            s.open_chat("mom");
        }),
        // Remonté au message cité pendant qu'un autre arrive : la vue ne bouge pas.
        Box::new(|s, d| {
            shot(s.main.window(), d, "replies");
            s.show_message("mom", "m1");
        }),
        Box::new(|s, _| {
            let m = msg("mom", "mom-new", "mom-p", 0, 0, Some("Dad says hi!"), None);
            let m = Message { timestamp: Timestamp::now(), ..m };
            s.message_upserted(m, false);
        }),
        // Réponse sur plusieurs lignes, fichiers déposés, message pas parti, dépôt en cours.
        Box::new(|s, d| {
            shot(s.main.window(), d, "reading-earlier");
            s.start_reply("mom", "m3");
            s.main.set_chat_draft("Of course!\nI'll bring dessert, and the photos\nfrom last summer".into());
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "writing");
            s.cancel_reply("mom");
            s.main.set_chat_draft("".into());
            s.send_as("demo".into(), conv("mom", "Mom", Timestamp::now(), "", true, false, &[("mom-p", "Mom")]), Body::Text("I'll be there at noon".into()), None);
            s.send_failed("demo", crate::i18n::tr("Not sent: the phone could not send it. Check its connection."), true);
            if let Some(chat) = s.chats.get_mut("mom") {
                chat.set_pending_view(&s.main, Some((None, "Itinerary.pdf · 1.2 MB".into())));
            }
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "not-sent");
            if let Some(chat) = s.chats.get_mut("mom") {
                chat.set_pending_view(&s.main, None);
                chat.set_drop_hint(&s.main, true);
            }
        }),
        // Photo en partance, puis pas partie, avec un fichier.
        Box::new(|s, d| {
            shot(s.main.window(), d, "drop");
            s.outbox.clear();
            s.main.set_view("list".into());
            s.open_chat("daniel");
            let daniel = conv("daniel", "Daniel Reyes", Timestamp::now(), "", true, false, &[("daniel-p", "Daniel Reyes")]);
            s.send_as("demo-photo".into(), daniel.clone(), Body::file(Source::Path("Lake.jpg".into())), None);
            s.send_as("demo-file".into(), daniel, Body::file(Source::Path("Itinerary.pdf".into())), None);
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "sending-files");
            for id in ["demo-photo", "demo-file"] {
                s.send_failed(id, crate::i18n::tr("Not sent: the phone could not send it. Check its connection."), true);
            }
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "files-not-sent");
            s.outbox.clear();
        }),
        Box::new(|s, _| {
            s.main.set_view("list".into());
            s.open_chat("dental");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "short");
            s.main.set_chat_deleting("r1".into());
        }),
        // Supprimer un message, supprimer une conversation, en archiver une.
        Box::new(|s, d| {
            shot(s.main.window(), d, "delete-message");
            s.close_inline();
            s.tidy_chosen("emma", "trash");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "delete-conversation");
            s.tidy_chosen("dental", "archive");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "archived");
            s.undo_tidy();
        }),
        Box::new(|s, _| s.start_forward("The view from the top is unreal")),
        Box::new(|s, d| {
            shot(s.main.window(), d, "forward");
            s.take_forward();
        }),
        Box::new(|s, _| {
            s.main.set_view("list".into());
            s.open_new();
        }),
        Box::new(|s, _| {
            s.main.set_new_query("li".into());
            s.filter_contacts("li");
        }),
        Box::new(|s, d| shot(s.main.window(), d, "new-conversation")),
        Box::new(|s, _| s.open_settings()),
        Box::new(|s, d| shot(s.main.window(), d, "settings")),
        Box::new(|s, _| {
            s.main.set_view("list".into());
            let m = msg("olivia", "olivia-new", "olivia-p", 0, 0, Some("Are you free for coffee tomorrow? There's a new place on Elm Street"), None);
            let m = Message { timestamp: Timestamp::now(), ..m };
            s.message_upserted(m, false);
        }),
        Box::new(|s, d| {
            if let Some(a) = &s.alert {
                shot(a.window(), d, "alert");
            }
        }),
        Box::new(|s, _| {
            s.hide_alert();
            s.update_available("9.9.9");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "update");
            s.update_clicked();
            s.update_progress(42);
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "update-downloading");
            s.update_step = UpdateStep::Ready;
            s.show_update();
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "update-ready");
            s.update_failed("");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "update-failed");
            s.dismiss_update();
            // Messages ouvert ailleurs, conversation sans alerte ; pas d'alerte à l'écran.
            s.set_dnd(DND_FOREVER);
            s.set_elsewhere(true);
            s.toggle_mute("climbing");
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "paused");
            s.set_elsewhere(false);
            s.toggle_mute("climbing");
            s.set_dnd(0);
            for c in s.convs.iter_mut().filter(|c| c.id == "mom") {
                c.pinned = true;
            }
            s.refresh_list();
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "pinned");
            s.main.set_unread_only(true);
            s.refresh_list();
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "unread");
            s.main.set_unread_only(false);
            s.refresh_list();
            s.open_chat("olivia");
        }),
        // MMS resté sur le téléphone, message retiré par son auteur, message supprimé.
        Box::new(|s, _| {
            let empty = |id: &str, status: MessageStatus, minutes: u32| Message {
                status,
                ..msg("olivia", id, "olivia-p", 0, minutes, None, None)
            };
            s.message_upserted(empty("o3", MessageStatus::WAITING_MANUAL_DOWNLOAD, 0), true);
            s.message_upserted(empty("o4", MessageStatus::RECEIVED_DELETED, 1), true);
            s.message_upserted(empty("o1", MessageStatus::DELETED, 0), true);
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "no-content");
            s.main.set_view("list".into());
            s.settings.conversations_in_windows = true;
            s.open_chat("climbing");
            if let Some(Chat { view: View::Window(w), .. }) = s.chats.get("climbing") {
                w.window().set_size(LogicalSize::new(260.0, 460.0));
            }
        }),
        Box::new(|s, d| {
            if let Some(Chat { view: View::Window(w), .. }) = s.chats.get("climbing") {
                shot(w.window(), d, "window");
            }
            s.set_link(crate::i18n::tr("The phone is not responding"));
        }),
        Box::new(|s, d| {
            if let Some(Chat { view: View::Window(w), .. }) = s.chats.get("climbing") {
                shot(w.window(), d, "window-status");
            }
        }),
        Box::new(|s, _| s.quit()),
    ];
    run_steps(std::rc::Rc::new(steps), 0, std::rc::Rc::new(dir));
}

/// Vues de la vidéo : liste, conversation, recherche, image collée, e-mail et numéro à copier,
/// code à usage unique, alerte avec le code, fenêtre à part épinglée.
fn start_video(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let steps: Vec<Box<dyn Fn(&mut State, &Path)>> = vec![
        Box::new(|s, d| shot(s.main.window(), d, "v01-list")),
        Box::new(|s, _| s.open_chat("emma")),
        Box::new(|s, d| shot(s.main.window(), d, "v02-conversation")),
        Box::new(|s, _| {
            s.main.set_chat_searching(true);
            s.main.set_chat_search_text("lake".into());
            s.search_changed("emma", "lake");
        }),
        Box::new(|s, d| shot(s.main.window(), d, "v03-search")),
        Box::new(|s, _| {
            s.main.set_chat_searching(false);
            s.main.set_chat_search_text("".into());
            s.search_close("emma");
            // Comme un Ctrl+V d'image : aperçu à confirmer.
            if let Ok(img) = image::load_from_memory(LAKE) {
                let img = img.to_rgba8();
                let (w, h) = (img.width() as usize, img.height() as usize);
                let rgba = img.into_raw();
                let preview = crate::media::preview(w, h, &rgba);
                if let Some(chat) = s.chats.get_mut("emma") {
                    chat.pending = Some(Pending::Image(Arc::new(Pasted { width: w, height: h, rgba })));
                    let label = crate::i18n::trf("Pasted image · {} × {}", &[&w, &h]);
                    chat.set_pending_view(&s.main, Some((Some(preview), label)));
                }
            }
        }),
        Box::new(|s, d| shot(s.main.window(), d, "v04-paste")),
        Box::new(|s, _| {
            s.cancel_pending("emma");
            s.main.set_view("list".into());
            s.open_chat("lucas");
        }),
        Box::new(|s, d| shot(s.main.window(), d, "v05-copy")),
        Box::new(|s, _| {
            s.main.set_view("list".into());
            s.open_chat("bank");
        }),
        Box::new(|s, d| shot(s.main.window(), d, "v06-code")),
        Box::new(|s, _| {
            s.close_inline();
            let m = msg("bank", "bank-new", "bank-p", 0, 0, Some("Northwind Bank: your sign-in code is 731590. It expires in 10 minutes. Never share it."), None);
            let m = Message { timestamp: Timestamp::now(), ..m };
            s.message_upserted(m, false);
        }),
        Box::new(|s, d| {
            if let Some(a) = &s.alert {
                shot(a.window(), d, "v07-alert");
            }
        }),
        Box::new(|s, _| {
            s.hide_alert();
            s.detach_chat("climbing", true);
            if let Some(Chat { view: View::Window(w), .. }) = s.chats.get("climbing") {
                w.window().set_size(LogicalSize::new(260.0, 460.0));
            }
        }),
        Box::new(|s, d| {
            shot(s.main.window(), d, "v08-main");
            if let Some(Chat { view: View::Window(w), .. }) = s.chats.get("climbing") {
                shot(w.window(), d, "v08-window");
            }
        }),
        Box::new(|s, _| s.quit()),
    ];
    run_steps(std::rc::Rc::new(steps), 0, std::rc::Rc::new(dir));
}

/// Une étape toutes les 1,5 s (le temps des vignettes et du défilement).
fn run_steps(steps: std::rc::Rc<Vec<Box<dyn Fn(&mut State, &Path)>>>, i: usize, dir: std::rc::Rc<PathBuf>) {
    slint::Timer::single_shot(Duration::from_millis(1500), move || {
        if let Some(step) = steps.get(i) {
            with(|s| step(s, &dir));
            run_steps(steps.clone(), i + 1, dir.clone());
        }
    });
}

fn shot(w: &slint::Window, dir: &Path, name: &str) {
    let Ok(buf) = w.take_snapshot() else { return };
    if let Some(img) = image::RgbaImage::from_raw(buf.width(), buf.height(), buf.as_bytes().to_vec()) {
        let _ = img.save(dir.join(format!("{name}.png")));
    }
}

// ------------------------------------------------------------ données fictives

/// Horodatage : `days` jours avant aujourd'hui, à hh:mm.
fn at(days: u64, h: u32, m: u32) -> Timestamp {
    let d = Local::now().date_naive().checked_sub_days(Days::new(days)).unwrap_or_default();
    let t = d.and_time(NaiveTime::from_hms_opt(h, m, 0).unwrap_or_default());
    Local
        .from_local_datetime(&t)
        .single()
        .map_or_else(Timestamp::now, |dt| Timestamp::from_micros(dt.timestamp_micros()))
}

fn person(id: &str, name: &str) -> Participant {
    Participant {
        id: id.into(),
        full_name: name.into(),
        first_name: name.split(' ').next().unwrap_or(name).into(),
        visible: true,
        ..Participant::default()
    }
}

fn conv(id: &str, name: &str, last: Timestamp, preview: &str, from_me: bool, unread: bool, others: &[(&str, &str)]) -> Conversation {
    let mut participants: Vec<Participant> = others.iter().map(|(i, n)| person(i, n)).collect();
    participants.push(Participant { is_me: true, ..person(ME, "Me") });
    Conversation {
        id: id.into(),
        name: name.into(),
        preview: Some(Preview { text: preview.into(), from_me, ..Preview::default() }),
        last_activity: last,
        unread,
        is_group: others.len() > 1,
        our_participant_id: ME.into(),
        kind: ConversationType::Rcs,
        status: gmessages_proto::ConversationStatus::Active,
        other_participant_ids: others.iter().map(|(i, _)| i.to_string()).collect(),
        participants,
        ..Conversation::default()
    }
}

fn conversations() -> Vec<Conversation> {
    vec![
        conv("bank", "Northwind Bank", at(0, 12, 4), "Northwind Bank: your sign-in code is 482913. It expires in 10 minutes.", false, true, &[("bank-p", "Northwind Bank")]),
        conv("daniel", "Daniel Reyes", at(0, 11, 52), "Running 10 min late, save me a seat!", false, true, &[("daniel-p", "Daniel Reyes")]),
        conv("emma", "Emma Collins", at(0, 9, 21), "See you at 7! I'll bring the snacks", false, false, &[("emma-p", "Emma Collins")]),
        conv(
            "climbing",
            "Weekend Climbing Crew",
            at(0, 8, 3),
            "Noah: Booked 4 spots for 7pm",
            false,
            true,
            &[("noah", "Noah Bennett"), ("lily", "Lily Chen"), ("sam", "Sam Ortiz")],
        ),
        conv("olivia", "Olivia Park", at(1, 21, 14), "Thanks for the book tip, I'm loving it so far", false, false, &[("olivia-p", "Olivia Park")]),
        conv("pharmacy", "Northwind Pharmacy", at(1, 16, 40), "Your prescription is ready for pickup at our Main St. location.", false, false, &[("pharmacy-p", "Northwind Pharmacy")]),
        conv("mom", "Mom", at(2, 19, 5), "Sounds good, see you Sunday", true, false, &[("mom-p", "Mom")]),
        conv("lucas", "Lucas Martin", at(3, 13, 30), "The slides look great, just sent my notes", false, false, &[("lucas-p", "Lucas Martin")]),
        conv("dental", "Riverside Dental", at(5, 10, 0), "Reminder: appointment on Tuesday at 10:30 AM. Reply C to confirm.", false, false, &[("dental-p", "Riverside Dental")]),
        conv("grace", "Grace Kim", at(8, 9, 12), "Happy birthday!! Have an amazing day", false, false, &[("grace-p", "Grace Kim")]),
    ]
}

fn msg(conv: &str, id: &str, sender: &str, days: u64, minutes: u32, text: Option<&str>, media: Option<Media>) -> Message {
    let ours = sender == ME;
    let mut parts = Vec::new();
    if let Some(m) = media {
        parts.push(MessagePart { part_id: None, content: PartContent::Media(m) });
    }
    if let Some(t) = text {
        parts.push(MessagePart { part_id: None, content: PartContent::Text(t.into()) });
    }
    Message {
        id: id.into(),
        conversation_id: conv.into(),
        sender_id: sender.into(),
        timestamp: at(days, minutes / 60, minutes % 60),
        status: if ours { MessageStatus::READ } else { MessageStatus::RECEIVED_DELIVERED },
        encrypted: conv == "mom" || conv == "emma",
        parts,
        ..Message::default()
    }
}

fn image(id: &str, w: i64, h: i64) -> Media {
    Media {
        format: MediaFormat::IMAGE_OTHER,
        media_id: id.into(),
        file_name: format!("{id}.jpg"),
        mime: "image/jpeg".into(),
        size: 180_000,
        dimensions: Some(Dimensions { width: w, height: h }),
        ..Media::default()
    }
}

fn messages(conv: &str) -> Vec<Message> {
    let hm = |h: u32, m: u32| h * 60 + m;
    match conv {
        "emma" => {
            let e = "emma-p";
            vec![
                msg(conv, "e1", e, 1, hm(18, 2), Some("Hey! Are we still on for the lake hike this weekend?"), None),
                msg(conv, "e2", ME, 1, hm(18, 5), Some("Absolutely. Saturday morning works best for me"), None),
                msg(conv, "e3", ME, 1, hm(18, 5), Some("Want to try the north loop this time?"), None),
                msg(conv, "e5", e, 0, hm(8, 41), None, Some(image("lake", 1200, 900))),
                msg(conv, "e6", e, 0, hm(8, 41), Some("The view from the top is unreal"), None),
                msg(conv, "e7", ME, 0, hm(8, 47), Some("Wow, that's gorgeous"), None),
                msg(conv, "e4", e, 0, hm(9, 12), Some("Trail info: https://example.com/north-loop"), None),
                msg(
                    conv,
                    "e8",
                    e,
                    0,
                    hm(9, 15),
                    None,
                    Some(Media {
                        format: MediaFormat::APPLICATION_OTHER,
                        media_id: "map".into(),
                        file_name: "Map.pdf".into(),
                        mime: "application/pdf".into(),
                        size: 2_457_600,
                        ..Media::default()
                    }),
                ),
                msg(conv, "e9", ME, 0, hm(9, 20), Some("Perfect, got it. I'll pick you up at 7"), None),
                msg(conv, "e10", e, 0, hm(9, 21), Some("See you at 7! I'll bring the snacks"), None),
            ]
        }
        "climbing" => vec![
            msg(conv, "k1", "noah", 0, hm(7, 40), Some("Who's in for the climbing gym Thursday?"), None),
            msg(conv, "k2", "lily", 0, hm(7, 44), Some("Me! 7pm?"), None),
            msg(conv, "k3", ME, 0, hm(7, 46), Some("Count me in"), None),
            msg(conv, "k4", "sam", 0, hm(7, 58), None, Some(image("gym", 1200, 900))),
            msg(conv, "k5", "sam", 0, hm(7, 58), Some("New routes went up yesterday, the purple one looks fun"), None),
            msg(conv, "k6", "noah", 0, hm(8, 3), Some("Booked 4 spots for 7pm"), None),
        ],
        "daniel" => vec![
            msg(conv, "d1", ME, 0, hm(11, 30), Some("Table's booked for noon at Luigi's"), None),
            msg(conv, "d2", "daniel-p", 0, hm(11, 52), Some("Running 10 min late, save me a seat!"), None),
        ],
        // Conversation plus courte que la fenêtre, avec de longues adresses.
        "dental" => vec![
            msg(conv, "r1", "dental-p", 6, hm(9, 0), Some("Hello,\nYour appointment is on Tuesday at 10:30 AM.\nView or change it here: https://example.com/visits/SmYeZt3MxmoFs4stbhjpKR"), None),
            msg(conv, "r2", "dental-p", 5, hm(10, 0), Some("Reminder: appointment on Tuesday at 10:30 AM. Reply C to confirm."), None),
            // Rendez-vous à venir : pied « Ajouter à l'agenda ».
            msg(conv, "r3", "dental-p", 0, hm(9, 0), Some("Your next appointment is confirmed for tomorrow at 2:30 PM with Dr. Lee, 120 Example Street."), None),
        ],
        // Code à usage unique (fictif).
        "bank" => vec![
            msg(conv, "b1", "bank-p", 3, hm(18, 30), Some("Northwind Bank: your sign-in code is 905217. It expires in 10 minutes. Never share it."), None),
            msg(conv, "b2", "bank-p", 0, hm(12, 4), Some("Northwind Bank: your sign-in code is 482913. It expires in 10 minutes. Never share it."), None),
        ],
        // E-mail et numéro (555-01xx : réservés à la fiction) à copier d'un clic.
        "lucas" => vec![
            msg(conv, "l1", ME, 3, hm(13, 2), Some("Can you send me your new contact details?"), None),
            msg(conv, "l2", "lucas-p", 3, hm(13, 10), Some("Sure! +1 555 010 0142, or lucas.martin@example.com"), None),
            msg(conv, "l3", ME, 3, hm(13, 12), Some("Thanks, saved"), None),
            msg(conv, "l4", "lucas-p", 3, hm(13, 30), Some("The slides look great, just sent my notes"), None),
        ],
        // Photos et fichier dans un même message, réactions, réponse qui cite un message.
        "mom" => {
            let p = "mom-p";
            let react = |m: Message, emoji: &str, who: &str| Message {
                reactions: vec![ReactionGroup { emoji: emoji.into(), participant_ids: vec![who.into()], ..ReactionGroup::default() }],
                ..m
            };
            let mut photos = msg(conv, "m1", p, 2, hm(18, 30), Some("Look what I found in the attic"), Some(image("lake", 1200, 900)));
            photos.parts.insert(1, MessagePart { part_id: None, content: PartContent::Media(image("gym", 1200, 900)) });
            let recipe = Media {
                format: MediaFormat::APPLICATION_OTHER,
                media_id: "recipe".into(),
                file_name: "Recipe.pdf".into(),
                mime: "application/pdf".into(),
                size: 412_000,
                ..Media::default()
            };
            photos.parts.insert(2, MessagePart { part_id: None, content: PartContent::Media(recipe) });
            let reply = msg(conv, "m2", ME, 2, hm(18, 41), Some("The lake! I remember that day"), None);
            vec![
                photos,
                react(Message { reply_to: Some("m1".into()), ..reply }, "❤️", p),
                react(msg(conv, "m3", p, 2, hm(19, 2), Some("Are you coming for lunch on Sunday?"), None), "👍", ME),
                msg(conv, "m4", ME, 2, hm(19, 5), Some("Sounds good, see you Sunday"), None),
            ]
        }
        "olivia" => vec![
            msg(conv, "o1", ME, 1, hm(20, 50), Some("You should read Project Hail Mary next"), None),
            msg(conv, "o2", "olivia-p", 1, hm(21, 14), Some("Thanks for the book tip, I'm loving it so far"), None),
        ],
        _ => Vec::new(),
    }
}

fn contacts() -> Vec<Contact> {
    [
        ("Amelia Brooks", "0101"),
        ("Daniel Reyes", "0102"),
        ("Emma Collins", "0103"),
        ("Grace Kim", "0104"),
        ("Lily Chen", "0105"),
        ("Lucas Martin", "0106"),
        ("Noah Bennett", "0107"),
        ("Olivia Park", "0108"),
        ("Sam Ortiz", "0109"),
        ("William Hughes", "0110"),
        ("Charlie Williams", "0111"),
        ("Natalie Lin", "0112"),
    ]
    .into_iter()
    .map(|(name, n)| Contact {
        name: name.into(),
        number: format!("+1206555{n}"),
        formatted_number: Some(format!("(206) 555-{n}")),
        ..Contact::default()
    })
    .collect()
}
