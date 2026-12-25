//! Rendez-vous datés repérés dans les messages reçus, pour les ajouter à l'agenda d'un clic.
//! Comme pour les codes : tout se fait à l'affichage, rien n'est envoyé ni gardé avant le clic.
//!
//! Une proposition fausse gêne plus qu'un oubli. Il faut donc un mot de rendez-vous, une date
//! et une heure proches, et le moindre doute (deux créneaux, jour qui ne correspond pas à la
//! date, question, livraison, publicité, annulation…) fait renoncer. Messages d'essai :
//! `events/tests.rs`.

use chrono::{DateTime, Datelike, Days, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};

use crate::codes;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Appointment,
    Meeting,
    Booking,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: Kind,
    /// Avec qui, ou où (« Dr Moreau », « Salon Exemple ») ; vide si le message ne le dit pas.
    pub who: String,
    pub start: NaiveDateTime,
    /// Fin, si le message la donne.
    pub end: Option<NaiveDateTime>,
    /// Adresse, ou lien de la visioconférence ; vide si le message n'en donne pas.
    pub place: String,
}

// ---------- Mots (minuscules, sans accents) ----------

/// Mots qui suffisent à annoncer un rendez-vous (« rendez-vous » et « check-up » : voir `anchors`).
const STRONG: &[&str] = &[
    "rdv", "rdvs", "rendezvous", "consultation", "teleconsultation", "entretien", "reunion", "convocation",
    "reservation", "appointment", "appt", "meeting", "interview", "booking", "checkup", "cita", "consulta",
    "entrevista", "reserva",
];
/// Mots qui n'annoncent un rendez-vous qu'avec une confirmation ou un rappel (`CONFIRMS`).
const WEAK: &[&str] = &[
    "seance", "visite", "intervention", "formation", "examen", "controle", "table", "creneau", "session",
    "visit", "sesion", "turno", "visita", "haircut", "massage", "vaccination", "detartrage", "irm",
    "lecon", "lesson", "signature", "revision", "inspection", "bilan", "soin", "clase",
];
/// Débuts de mots de confirmation ou de rappel.
const CONFIRMS: &[&str] = &[
    "confirm", "rappel", "remind", "recordatorio", "recorda", "prevu", "program", "scheduled", "booked", "convoqu",
    "note", "enregistre", "calee", "planifie", "fixe",
];
/// Avant le mot : ce rendez-vous n'existe pas (encore), ou est celui de quelqu'un d'autre.
const NOT_OURS: &[&str] = &[
    "sans", "without", "sin", "pas", "aucun", "aucune", "no", "prendre", "prenez", "prends", "reprendre", "prise",
    "fixer", "proposer", "planifier", "programmer", "choisir", "reserver", "demande", "request", "solicitud", "book", "make", "schedule", "pedir", "pida", "mon",
    "mes", "my", "mi", "son", "his", "her", "tengo", "i",
    "il", "elle", "he", "she", "got", "not", "grand", "avait", "avais", "avions", "had", "tenia", "teniamos", "bloquear",
];
/// N'importe où dans le message : ce n'est pas un rendez-vous (livraisons, publicité, factures,
/// demandes en attente).
const VETO: &[&str] = &[
    "colis", "livraison", "livreur", "livre", "livree", "chronopost", "colissimo", "dpd", "dhl", "ups", "fedex", "parcel",
    "package", "delivery", "deliver", "delivered", "courier", "paquete", "entrega", "entregado", "reparto", "soldes",
    "promo", "promos", "promotion", "promotions", "profitez", "discount", "coupon", "descuento", "descuentos",
    "oferta", "ofertas", "rebajas", "echeance", "impaye", "invoice", "overdue", "factura",
    "webinaire", "webinar", "inscrivez", "gagnez", "waitlist", "waitlisted", "maybe", "perhaps", "quizas", "creo", "crois", "doute", "mdr", "ptdr", "lol", "haha", "jaja", "vencimiento", "pending", "unconfirmed", "pendiente",
];
const CANCELLED: &[&str] =
    &["annule", "annulee", "annules", "annulees", "cancelled", "canceled", "cancelado", "cancelada", "anulado", "anulada"];
/// Juste avant : une condition, pas une annulation (« RDV non annulé 24h avant », « peut être annulé »).
const NOT_CANCELLED: &[&str] = &["non", "not", "pas", "etre", "be", "ser", "si", "if", "no", "toute", "any", "cualquier"];
const MOVED: &[&str] = &[
    "deplace", "deplacee", "reporte", "reportee", "decale", "decalee", "avancee", "modifie", "modifiee",
    "rescheduled", "moved", "changed", "postponed", "cambiado", "cambiada", "reprogramado", "reprogramada",
    "aplazado", "aplazada",
];
/// Dans la phrase du créneau : des heures d'ouverture ou une proposition.
const OPENING: &[&str] = &[
    "ouvert", "ouverte", "ouverts", "ouvertes", "ouverture", "ferme", "fermes", "fermee", "fermeture", "horaires", "joignable",
    "open", "opening", "opens", "closed", "closes", "closing", "abierto", "abierta", "abrimos", "cerrado", "cerrada",
    "horario", "horarios", "disponible", "disponibles", "libre", "libres", "available", "propose", "proposons",
    "proposer", "propone", "proponemos", "libere", "liberer", "plazas", "pourra",
];
/// Juste avant le créneau : une date limite, ou un appel à passer.
const DEADLINE: &[&str] = &[
    "avant", "before", "antes", "until", "till", "by", "jusqu", "hasta", "limite", "tard", "depuis", "since", "desde",
    "appelez", "appeler", "call", "llame", "llamar",
];

const WEEKDAYS: [&[&str]; 7] = [
    &["lundi", "monday", "lunes"],
    &["mardi", "tuesday", "martes"],
    &["mercredi", "wednesday", "miercoles"],
    &["jeudi", "thursday", "jueves"],
    &["vendredi", "friday", "viernes"],
    &["samedi", "saturday", "sabado"],
    &["dimanche", "sunday", "domingo"],
];
/// Abrégés : seulement devant une date (« sam 16/05 ») ou avec un point (« sam. à 11h »).
const WEEKDAYS_SHORT: [&[&str]; 7] = [
    &["lun", "mon"],
    &["mar", "tue", "tues"],
    &["mer", "wed", "mie"],
    &["jeu", "thu", "thur", "thurs", "jue"],
    &["ven", "fri", "vie"],
    &["sam", "sat", "sab"],
    &["dim", "sun", "dom"],
];
const MONTHS: [&[&str]; 12] = [
    &["janvier", "janv", "jan", "january", "enero", "ene"],
    &["fevrier", "fevr", "fev", "february", "feb", "febrero"],
    &["mars", "mar", "march", "marzo"],
    &["avril", "avr", "april", "apr", "abril", "abr"],
    &["mai", "may", "mayo"],
    &["juin", "june", "jun", "junio"],
    &["juillet", "juil", "july", "jul", "julio"],
    &["aout", "august", "aug", "agosto", "ago"],
    &["septembre", "sept", "sep", "september", "septiembre"],
    &["octobre", "oct", "october", "octubre"],
    &["novembre", "nov", "november", "noviembre"],
    &["decembre", "dec", "december", "diciembre", "dic"],
];
/// Mois écrits devant le jour (« January 5 ») : l'anglais seulement.
const ENGLISH_MONTHS: &[&str] = &[
    "january", "jan", "february", "feb", "march", "mar", "april", "apr", "may", "june", "jun", "july", "jul", "august",
    "aug", "september", "sept", "sep", "october", "oct", "november", "nov", "december", "dec",
];
/// Un point après ces mots ne finit pas la phrase.
const ABBREVIATIONS: &[&str] = &[
    "dr", "dra", "mr", "mrs", "ms", "mme", "mlle", "me", "pr", "st", "ste", "av", "bd", "blvd", "ave", "rd", "tel", "no", "sra", "pers",
];

// ---------- Découpage ----------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    /// Nombre et son nombre de chiffres.
    Num(u32, usize),
    Mark(char),
    Line,
}

/// Adresse web, e-mail ou numéro de téléphone, retiré du texte analysé.
const CONTACT: char = '\u{1}';

/// Message découpé : `at[i]` donne le début et la fin (exclue) de `tok[i]`, en caractères.
struct Text {
    raw: Vec<char>,
    tok: Vec<Tok>,
    at: Vec<(usize, usize)>,
    /// Numéro de la phrase de chaque élément.
    phrase: Vec<usize>,
}

impl Text {
    fn new(text: &str) -> Text {
        let raw: Vec<char> = text.chars().collect();
        let c = without_contacts(text, &raw);
        let mut t = Text { raw, tok: Vec::new(), at: Vec::new(), phrase: Vec::new() };
        let mut i = 0;
        while i < c.len() {
            let from = i;
            let tok = if c[i] == '\n' {
                i += 1;
                Tok::Line
            } else if c[i].is_ascii_digit() {
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
                let s: String = c[from..i].iter().collect();
                Tok::Num(s.parse().unwrap_or(u32::MAX), i - from)
            } else if c[i].is_alphabetic() {
                while i < c.len() && c[i].is_alphabetic() {
                    i += 1;
                }
                Tok::Word(c[from..i].iter().collect())
            } else {
                i += 1;
                if c[from].is_whitespace() {
                    continue;
                }
                Tok::Mark(if c[from] == '’' { '\'' } else { c[from] })
            };
            t.tok.push(tok);
            t.at.push((from, i));
        }
        let mut n = 0;
        for i in 0..t.tok.len() {
            t.phrase.push(n);
            if t.ends_phrase(i) {
                n += 1;
            }
        }
        t
    }

    fn word(&self, i: usize) -> &str {
        match self.tok.get(i) {
            Some(Tok::Word(w)) => w,
            _ => "",
        }
    }

    fn mark(&self, i: usize, m: char) -> bool {
        self.tok.get(i) == Some(&Tok::Mark(m))
    }

    fn num(&self, i: usize) -> Option<(u32, usize)> {
        match self.tok.get(i) {
            Some(&Tok::Num(n, len)) => Some((n, len)),
            _ => None,
        }
    }

    fn is(&self, i: usize, words: &[&str]) -> bool {
        words.contains(&self.word(i))
    }

    /// Rien entre `i` et le suivant (« 17h30 »).
    fn glued(&self, i: usize) -> bool {
        self.at.get(i + 1).is_some_and(|n| n.0 == self.at[i].1)
    }

    fn ends_phrase(&self, i: usize) -> bool {
        match self.tok[i] {
            Tok::Mark('!' | '?' | ';') => true,
            Tok::Mark('.') => {
                let before = i.checked_sub(1).map_or("", |k| self.word(k));
                !self.glued(i) && (before == "h" || before.chars().count() != 1) && !ABBREVIATIONS.contains(&before) && !short_date_word(before)
            }
            _ => false,
        }
    }

    fn any(&self, words: &[&str]) -> bool {
        (0..self.tok.len()).any(|i| self.is(i, words))
    }

    fn starts_any(&self, p: usize, stems: &[&str]) -> bool {
        (0..self.tok.len()).any(|i| self.phrase[i] == p && stems.iter().any(|s| self.word(i).starts_with(s)))
    }

    /// Texte d'origine, de l'élément `a` à l'élément `b` (exclu).
    fn slice(&self, a: usize, b: usize) -> String {
        if a >= b {
            return String::new();
        }
        self.raw[self.at[a].0..self.at[b - 1].1].iter().collect()
    }
}

/// Jour ou mois abrégé, qui peut être suivi d'un point.
fn short_date_word(w: &str) -> bool {
    WEEKDAYS_SHORT.iter().any(|d| d.contains(&w)) || (w.len() <= 5 && w != "mai" && w != "mars" && month(w).is_some())
}

/// Texte plié (`codes::fold`), un caractère pour un caractère, où les adresses web, e-mails et
/// numéros de téléphone sont remplacés : leurs chiffres ne sont ni des dates ni des heures.
fn without_contacts(text: &str, raw: &[char]) -> Vec<char> {
    let mut c: Vec<char> = raw.iter().map(|&x| if x == '\r' { ' ' } else { codes::fold(x) }).collect();
    let mut blank = |a: usize, b: usize| {
        c[a..b].fill(' ');
        c[a] = CONTACT;
    };
    // Adresses : un « mot » entier, jusqu'aux blancs.
    let mut from = 0;
    while from < raw.len() {
        let end = (from..raw.len()).find(|&k| raw[k].is_whitespace()).unwrap_or(raw.len());
        let w: String = raw[from..end].iter().collect::<String>().to_lowercase();
        let path = w.contains('.') && w.contains('/') && w.chars().filter(|x| x.is_alphabetic()).count() > 4;
        if w.contains("://") || w.starts_with("www.") || w.starts_with("(www.") || w.contains('@') || path {
            blank(from, end);
        }
        from = end + 1;
    }
    // Numéros de téléphone. « 05.01.2027 10 » leur ressemble : une date reste.
    let starts: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
    let char_at = |byte: usize| starts.partition_point(|&b| b < byte);
    let mut base = 0;
    while let Some((a, b, _)) = codes::find_contact(&text[base..]) {
        let s = &text[base + a..base + b];
        let groups: Vec<&str> = s.split(|x: char| !x.is_ascii_digit()).filter(|g| !g.is_empty()).collect();
        let date = matches!(groups[..], [d, m, y, ..] if d.len() == 2 && m.len() == 2 && y.len() == 4 && y.starts_with("20"));
        if !date {
            blank(char_at(base + a), char_at(base + b));
        }
        base += b;
    }
    c
}

// ---------- Dates ----------

/// Élément repéré, de `a` à `b` (exclu).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span<T> {
    a: usize,
    b: usize,
    v: T,
}

/// Une date, ou `None` si elle est contradictoire ou ambiguë.
type DateSpan = Span<Option<NaiveDate>>;

fn month(w: &str) -> Option<u32> {
    MONTHS.iter().position(|m| m.contains(&w)).map(|i| i as u32 + 1)
}

fn weekday(w: &str, names: &[&[&str]; 7]) -> Option<Weekday> {
    let i = names.iter().position(|d| d.contains(&w))?;
    Weekday::try_from(i as u8).ok()
}

/// Date sans année : la prochaine. Mais dans plus de neuf mois, c'est plutôt celle qui vient de
/// passer (« votre RDV du 20/12 », reçu le 25/12).
fn without_year(received: NaiveDate, month: u32, day: u32) -> Option<NaiveDate> {
    let this = NaiveDate::from_ymd_opt(received.year(), month, day);
    if this.is_some_and(|d| d >= received) {
        return this;
    }
    let next = NaiveDate::from_ymd_opt(received.year() + 1, month, day);
    next.filter(|&n| n - received <= Duration::days(270)).or(this)
}

fn year(t: &Text, i: usize) -> Option<i32> {
    t.num(i).filter(|&(y, len)| len == 4 && (2000..2100).contains(&y)).map(|(y, _)| y as i32)
}

struct Reader<'a> {
    t: &'a Text,
    received: NaiveDate,
    /// Message en anglais : « 04/05 » peut être le 5 avril.
    english: bool,
}

impl Reader<'_> {
    /// Dates du message, dans l'ordre ; celles qui se suivent (« demain 26/12 ») sont réunies.
    fn dates(&self) -> Vec<DateSpan> {
        let mut out: Vec<DateSpan> = Vec::new();
        let mut i = 0;
        while i < self.t.tok.len() {
            let Some(d) = self.date_at(i) else {
                i += 1;
                continue;
            };
            i = d.b;
            if let Some(last) = out.last_mut()
                && (last.b..d.a).all(|k| self.t.is(k, &["le", "the", "on", "el", "soit"]) || matches!(self.t.tok[k], Tok::Mark(',' | '(' | '-' | ':')))
            {
                if last.v != d.v {
                    last.v = None;
                }
                last.b = d.b;
                continue;
            }
            out.push(d);
        }
        out
    }

    fn date_at(&self, i: usize) -> Option<DateSpan> {
        let t = self.t;
        let span = |b: usize, v: Option<NaiveDate>| Some(Span { a: i, b, v });
        if let Some(b) = self.relative(i) {
            return span(b.0, self.received.checked_add_days(Days::new(b.1)));
        }
        let full = weekday(t.word(i), &WEEKDAYS);
        if let Some(wd) = full.or_else(|| weekday(t.word(i), &WEEKDAYS_SHORT)) {
            let dot = t.mark(i + 1, '.');
            let mut j = i + 1;
            // (« Restaurante Mar el 05/03 » : pas un mardi.)
            while matches!(t.tok.get(j), Some(Tok::Mark('.' | ','))) || (full.is_some() || dot) && t.is(j, &["le", "the", "el"]) {
                j += 1;
            }
            if let Some((b, v)) = self.calendar(j, Some(wd)) {
                return span(b, v);
            }
            // « mardi 5 à 10h » : le jour du mois seul, vérifié par le jour de la semaine.
            if let Some((n, len)) = t.num(j)
                && len <= 2
                && self.time_at(j).is_none()
                && !(t.is(j + 1, &["a", "to", "et", "h"]) && self.time_at(j + 2).is_some() && t.is(j - 1, &["de", "from"]))
            {
                let mut b = j + 1;
                if t.is(b, &["er", "st", "nd", "rd", "th"]) {
                    b += 1;
                }
                let day = (0..35).filter_map(|k| self.received.checked_add_days(Days::new(k))).find(|d| d.day() == n);
                return span(b, day.filter(|d| d.weekday() == wd));
            }
            if full.is_none() && !(dot && !self.english) {
                return None;
            }
            // Jour seul : le prochain. Le même jour que la réception, « next » et les
            // habitudes (« chaque mardi ») restent ambigus.
            let before = i.checked_sub(1).map_or("", |k| t.word(k));
            let doubt = ["next", "last", "every", "chaque", "tous", "cada", "les", "los"].contains(&before)
                || t.is(i + 1, &["dernier", "pasado"])
                || self.received.weekday() == wd;
            let b = if t.is(i + 1, &["prochain", "proximo"]) || (dot && full.is_none()) { i + 2 } else { i + 1 };
            let day = (1..7).filter_map(|k| self.received.checked_add_days(Days::new(k))).find(|d| d.weekday() == wd);
            return span(b, day.filter(|_| !doubt));
        }
        let (b, v) = self.calendar(i, None)?;
        span(b, v)
    }

    /// « demain », « ce soir », « après-demain » : (fin, jours après la réception).
    fn relative(&self, i: usize) -> Option<(usize, u64)> {
        let t = self.t;
        // Moment de la journée : « demain matin », « tomorrow evening ».
        let part = |b: usize| if t.is(b, &["matin", "soir", "morning", "afternoon", "evening"]) { b + 1 } else { b };
        match t.word(i) {
            "demain" | "tomorrow" => Some((part(i + 1), 1)),
            // « por la mañana » : le matin.
            "manana" if i == 0 || !t.is(i - 1, &["la", "pasado"]) => Some((i + 1, 1)),
            "pasado" if t.is(i + 1, &["manana"]) => Some((i + 2, 2)),
            "apres" if t.is(i + 1, &["demain"]) => Some((part(i + 2), 2)),
            "apres" if t.mark(i + 1, '-') && t.is(i + 2, &["demain"]) => Some((part(i + 3), 2)),
            "today" | "tonight" | "hoy" => Some((i + 1, 0)),
            "aujourd" if t.mark(i + 1, '\'') && t.is(i + 2, &["hui"]) => Some((i + 3, 0)),
            "ce" if t.is(i + 1, &["soir", "matin", "midi"]) => Some((i + 1 + usize::from(t.word(i + 1) != "midi"), 0)),
            "this" if t.is(i + 1, &["morning", "afternoon", "evening"]) => Some((i + 2, 0)),
            _ => None,
        }
    }

    /// Date du calendrier : « 26/12 », « 26.12.2026 », « 2026-12-26 », « 5 janvier », « January 5th, 2027 ».
    /// `wd` : jour de la semaine écrit devant.
    fn calendar(&self, i: usize, wd: Option<Weekday>) -> Option<(usize, Option<NaiveDate>)> {
        let t = self.t;
        let agrees = |d: Option<NaiveDate>| d.filter(|d| wd.is_none_or(|w| d.weekday() == w));
        // « January 5 », « Dec. 26th, 2026 ».
        if t.is(i, ENGLISH_MONTHS) {
            let m = month(t.word(i))?;
            let j = if t.mark(i + 1, '.') { i + 2 } else { i + 1 };
            let (day, _) = t.num(j).filter(|&(d, len)| len <= 2 && (1..=31).contains(&d))?;
            if self.time_at(j).is_some() {
                return None;
            }
            let mut b = j + 1;
            if t.is(b, &["st", "nd", "rd", "th"]) {
                b += 1;
            }
            let (b, d) = self.with_year(b, m, day);
            return Some((b, agrees(d)));
        }
        let (n, len) = t.num(i)?;
        if len == 4 {
            // 2026-12-26
            let y = year(t, i)?;
            let (m, d) = (t.num(i + 2)?, t.num(i + 4)?);
            let ok = (t.mark(i + 1, '-') && t.mark(i + 3, '-')) || (t.mark(i + 1, '/') && t.mark(i + 3, '/'));
            return (ok && m.1 == 2 && d.1 == 2).then(|| (i + 5, agrees(NaiveDate::from_ymd_opt(y, m.0, d.0))));
        }
        if len > 2 || n == 0 {
            return None;
        }
        // « 5 janvier », « 1er mars 2027 », « 5 de enero de 2027 ».
        let mut j = i + 1;
        if t.is(j, &["er", "st", "nd", "rd", "th"]) {
            j += 1;
        }
        if t.is(j, &["de", "of"]) {
            j += 1;
        }
        if let Some(m) = month(t.word(j)).filter(|_| n <= 31) {
            let b = if t.mark(j + 1, '.') && short_date_word(t.word(j)) { j + 2 } else { j + 1 };
            let (b, d) = self.with_year(b, m, n);
            return Some((b, agrees(d)));
        }
        // « 26/12 », « 26/12/2026 », « 26.12 », « 26-12-2026 ».
        let sep = match t.tok.get(i + 1) {
            Some(&Tok::Mark(c @ ('/' | '.' | '-'))) if t.glued(i) && t.glued(i + 1) => c,
            _ => return None,
        };
        let (n2, len2) = t.num(i + 2).filter(|&(_, l)| l <= 2)?;
        let before = i.checked_sub(1);
        if before.is_some_and(|k| matches!(t.tok[k], Tok::Mark('/' | '.' | '-' | '+')) && t.glued(k) && wd.is_none()) {
            return None;
        }
        let mut b = i + 3;
        let mut y = None;
        if t.mark(b, sep) && t.glued(i + 2) {
            y = match t.num(b + 1) {
                Some((y, 2)) => Some(2000 + y as i32),
                _ => year(t, b + 1),
            };
            y?;
            b += 2;
        }
        let introduced = wd.is_some() || before.is_some_and(|k| t.is(k, &["le", "du", "au", "el", "del", "al", "on", "the"]));
        // Sans année, « 26.12 » peut être un montant, « 10-12 » une plage, « 7/7 » tous les jours.
        let plain = y.is_some()
            || match sep {
                '/' => introduced || (n, n2) != (7, 7),
                '.' => introduced && len == 2 && len2 == 2,
                _ => false,
            };
        // « 26/12/2026 €» ou « 1/2h » : autre chose.
        if !plain || (t.mark(b, '/') && t.glued(b - 1)) || matches!(t.tok.get(b), Some(Tok::Mark('€' | '%' | '$'))) {
            return None;
        }
        let resolve = |d: u32, m: u32| match y {
            Some(y) => NaiveDate::from_ymd_opt(y, m, d),
            None => without_year(self.received, m, d),
        };
        let day_first = resolve(n, n2);
        if !self.english {
            return day_first.map(|d| (b, agrees(Some(d))));
        }
        // En anglais, jour ou mois en premier : il faut qu'une seule lecture tienne.
        let soon = |d: &NaiveDate| (0..=180).contains(&(*d - self.received).num_days());
        let mut reads: Vec<NaiveDate> = [day_first, resolve(n2, n)].into_iter().flatten().collect();
        reads.dedup();
        if reads.is_empty() {
            return None;
        }
        if wd.is_some() {
            reads.retain(|d| agrees(Some(*d)).is_some());
        }
        if reads.len() > 1 {
            reads.retain(soon);
        }
        Some((b, if let [one] = reads[..] { Some(one) } else { None }))
    }

    /// Année facultative après le jour et le mois : (fin, date).
    fn with_year(&self, b: usize, m: u32, d: u32) -> (usize, Option<NaiveDate>) {
        let j = if self.t.mark(b, ',') || self.t.is(b, &["de", "del"]) { b + 1 } else { b };
        match year(self.t, j) {
            Some(y) => (j + 1, NaiveDate::from_ymd_opt(y, m, d)),
            None => (b, without_year(self.received, m, d)),
        }
    }

    // ---------- Heures ----------

    /// Heure écrite à `i` : (fin, minutes depuis minuit, matin ou après-midi précisé).
    fn time_at(&self, i: usize) -> Option<(usize, u32, bool)> {
        let t = self.t;
        let before = i.checked_sub(1).map_or("", |k| t.word(k));
        if t.is(i, &["midi", "noon", "mediodia"]) {
            let afternoon = before == "apres" || i > 1 && t.mark(i - 1, '-') && t.is(i - 2, &["apres"]);
            return (!afternoon && before != "entre").then_some((i + 1, 720, true));
        }
        let (h, len) = t.num(i)?;
        if len > 2 || h > 23 || i > 0 && matches!(t.tok[i - 1], Tok::Mark(':' | '/' | '.' | ',' | '+')) && t.glued(i - 1) {
            return None;
        }
        let mut b = i + 1;
        let mut m = 0;
        let mut hours_word = false;
        if t.mark(b, ':') && t.glued(i) && t.glued(b) {
            m = t.num(b + 1).filter(|&(_, l)| l == 2)?.0;
            b += 2;
            // Secondes.
            if t.mark(b, ':') && t.glued(b) && t.num(b + 1).is_some_and(|x| x.1 == 2) {
                b += 2;
            }
            if t.is(b, &["h", "hs", "hrs"]) {
                b += 1;
            }
        } else if t.is(b, &["h", "hs", "hrs", "heure", "heures", "horas"]) {
            hours_word = true;
            b += 1;
            if let Some((n, 2)) = t.num(b)
                && n < 60
                && !matches!(t.tok.get(b + 1), Some(Tok::Mark('/')))
                && month(t.word(b + 1)).is_none()
            {
                m = n;
                b += 1;
                hours_word = false;
                if t.is(b, &["min", "mn"]) {
                    b += 1;
                }
            }
        }
        let bare = b == i + 1;
        // « 5pm », « 10:30 AM », « 4 p.m. ».
        let half = match t.word(b) {
            "am" => Some((b + 1, 0)),
            "pm" => Some((b + 1, 12)),
            w @ ("a" | "p") if t.mark(b + 1, '.') && t.word(b + 2) == "m" => {
                Some((b + 3 + usize::from(t.mark(b + 3, '.') && !t.ends_phrase(b + 3)), if w == "a" { 0 } else { 12 }))
            }
            _ => None,
        };
        let mut h = h;
        let mut sure = false;
        if let Some((end, add)) = half {
            if !(1..=12).contains(&h) {
                return None;
            }
            h = h % 12 + add;
            b = end;
            sure = true;
        } else if bare {
            return None;
        }
        if m > 59 {
            return None;
        }
        // Une durée : « dans 2h », « sous 48h », « 24h avant », « 24h/24 ».
        if !sure {
            let two = i.checked_sub(2).map_or("", |k| t.word(k));
            let length = ["dans", "sous", "pendant", "duree", "dure", "in", "within", "for", "durante", "dura", "les", "toutes"].contains(&before)
                || before == "de" && ["duree", "moins", "plus", "delai", "minimum"].contains(&two)
                || i > 1 && t.mark(i - 1, ':') && two == "duree";
            let around = t.is(b, &["avant", "apres", "before", "after", "ago", "antes", "plus"])
                || t.is(b, &["a", "d"]) && (t.is(b + 1, &["l"]) || t.mark(b + 1, '\'')) && t.is(b + 2, &["avance"])
                || t.mark(b, '/');
            if length || (hours_word || m != 0) && around {
                return None;
            }
        }
        // « 7h du soir », « 5:00 de la tarde ».
        if !sure && h < 12 {
            let evening = t.is(b, &["du"]) && t.is(b + 1, &["soir"])
                || t.is(b, &["de"]) && t.is(b + 1, &["la"]) && t.is(b + 2, &["tarde", "noche"]);
            if evening {
                h += 12;
                b += if t.is(b, &["du"]) { 2 } else { 3 };
                sure = true;
            }
        }
        Some((b, h * 60 + m, sure))
    }

    /// Heures du message ; une plage (« de 14h à 15h30 », « 2-4pm ») n'en fait qu'une.
    fn times(&self, dates: &[DateSpan]) -> Vec<Span<(u32, Option<u32>)>> {
        let t = self.t;
        let mut out = Vec::new();
        let mut i = 0;
        while i < t.tok.len() {
            if let Some(d) = dates.iter().find(|d| d.a <= i && i < d.b) {
                i = d.b;
                continue;
            }
            let first = self.time_at(i).or_else(|| {
                // « 14-16h », « de 14 à 16h », « from 2 to 4pm » : l'heure de fin donne l'unité.
                let (h, len) = t.num(i)?;
                let j = self.until(i, i + 1)?;
                (len <= 2 && h < 24 && dates.iter().all(|d| j < d.a || d.b <= j)).then_some(())?;
                let end = self.time_at(j)?;
                (h * 60 < end.1).then_some((i + 1, h * 60, false))
            });
            let Some((mut b, mut start, sure)) = first else {
                i += 1;
                continue;
            };
            let mut end = None;
            if let Some(j) = self.until(i, b)
                && let Some((e, stop, stop_sure)) = self.time_at(j)
            {
                // « 2:00 - 3:30 PM » : l'après-midi vaut pour les deux.
                if stop_sure && !sure && stop > 720 && start < 720 && start + 720 < stop {
                    start += 720;
                }
                b = e;
                end = (start < stop).then_some(stop);
            } else if self.english && !sure && start < 7 * 60 {
                // « at 2:30 » en anglais : après-midi, sans doute, mais rien ne le dit.
                i = b;
                continue;
            }
            out.push(Span { a: i, b, v: (start, end) });
            i = b;
        }
        out
    }

    /// Position de l'heure de fin si ce qui suit l'heure `a..b` annonce une plage.
    fn until(&self, a: usize, b: usize) -> Option<usize> {
        let t = self.t;
        let before = a.checked_sub(1).map_or("", |k| t.word(k));
        let between = ["entre", "between"].contains(&before) || before == "las" && a > 1 && t.is(a - 2, &["entre"]);
        let j = match (t.tok.get(b)?, t.word(b)) {
            (Tok::Mark('-'), _) => b + 1,
            (Tok::Mark('>'), _) => b + 1,
            (_, "et" | "and" | "y") if between => b + 1,
            (_, "a" | "to" | "until" | "till" | "hasta" | "au") => b + 1,
            (_, "jusqu") if t.mark(b + 1, '\'') => b + 3,
            _ => return None,
        };
        // « a las 16:00 », « y las 18:00 ».
        Some(if t.is(j, &["las", "la"]) { j + 1 } else { j })
    }
}

// ---------- Décision ----------

/// Rendez-vous annoncé par un message reçu le `received` (heure de ce PC), s'il n'y en a qu'un et
/// qu'il est à venir à ce moment-là.
pub fn find_event(text: &str, received: NaiveDateTime) -> Option<Event> {
    // La plupart des messages : ni chiffre ni « midi », rien à analyser.
    if !text.bytes().any(|b| b.is_ascii_digit()) && !["midi", "noon", "mediod"].iter().any(|w| text.to_lowercase().contains(w)) {
        return None;
    }
    let t = Text::new(text);
    let anchors = anchors(&t);
    if anchors.is_empty() || vetoed(&t, text) {
        return None;
    }
    let english = t.any(&["your", "appointment", "appt", "reminder", "scheduled", "meeting", "booking", "is", "with"])
        && !t.any(&["votre", "vous", "rdv", "su", "cita", "le", "el"]);
    let reader = Reader { t: &t, received: received.date(), english };
    let dates = reader.dates();
    if dates.is_empty() {
        return None;
    }
    let times = reader.times(&dates);
    // « est avancé au… », mais pas « 10 min en avance ».
    let moved = (0..t.tok.len()).find(|&i| t.is(i, MOVED) || i > 0 && t.is(i, &["avance"]) && t.is(i - 1, &["est", "ete", "sera", "avons"]));

    let mut found: Vec<Slot> = Vec::new();
    for (n, d) in dates.iter().enumerate() {
        let time = match time_of(&t, &dates, &times, n) {
            Pair::None => continue,
            Pair::Doubt => return None,
            Pair::Time(x) => x,
        };
        let (a, b) = (d.a.min(time.a), d.b.max(time.b));
        if skipped(&t, a, moved) {
            continue;
        }
        // Un choix à faire : « 10h ou 14h », « mardi 10h ou jeudi 14h ».
        let choice = t.is(b, &["ou", "or", "o", "u"]) && (b..b + 5).any(|k| dates.iter().any(|x| x.a == k) || times.iter().any(|x| x.a == k));
        // Jour et date qui ne vont pas ensemble, date ambiguë.
        let Some(day) = d.v.filter(|_| !choice) else { return None };
        let at = |min: u32| day.and_hms_opt(min / 60, min % 60, 0);
        let start = at(time.v.0)?;
        if start <= received || start - received > Duration::days(730) {
            continue;
        }
        let slot = Slot { a, phrase: t.phrase[a], start, end: time.v.1.and_then(at) };
        if !found.iter().any(|f| f.start == start) {
            found.push(slot);
        }
    }
    // Le créneau est dans la phrase du mot « rendez-vous », ou au début de la suivante.
    let first_of = |p: usize| t.phrase.iter().position(|&x| x == p).unwrap_or(0);
    let linked = |s: &Slot, k: usize| {
        t.phrase[k] == s.phrase && s.a.abs_diff(k) <= 40 || t.phrase[k] + 1 == s.phrase && s.a - first_of(s.phrase) <= 5
    };
    found.retain(|s| anchors.iter().any(|&(k, _)| linked(s, k)));
    let slot = match (&found[..], moved) {
        ([one], _) => one,
        // « déplacé du 12/01 à 14h au 14/01 à 10h » : le nouveau.
        ([.., last], Some(_)) => last,
        _ => return None,
    };
    // Une question propose un créneau, sauf celle qui demande de confirmer.
    let asked = (0..t.tok.len()).any(|i| t.phrase[i] == slot.phrase && t.mark(i, '?'));
    if asked && !t.starts_any(slot.phrase, &["confirm", "rappel", "remind"]) {
        return None;
    }
    let kind = anchors.iter().filter(|a| linked(slot, a.0)).min_by_key(|a| a.0.abs_diff(slot.a)).map_or(Kind::Appointment, |a| a.1);
    let (place, venue) = place(&t, text);
    let who = person(&t).or(venue).or_else(|| prefix(&t)).unwrap_or_default();
    Some(Event { kind, who, start: slot.start, end: slot.end, place })
}

struct Slot {
    a: usize,
    phrase: usize,
    start: NaiveDateTime,
    end: Option<NaiveDateTime>,
}

/// Mots de rendez-vous qui comptent, et leur position.
fn anchors(t: &Text) -> Vec<(usize, Kind)> {
    // Un ordre (« planifier », « programmez ») ne confirme rien.
    const ORDERS: &[&str] = &["planifier", "planifiez", "programmer", "programmez", "fixer", "fixez", "enregistrer", "enregistrez"];
    let confirmed = (0..t.tok.len()).any(|i| !t.is(i, ORDERS) && CONFIRMS.iter().any(|s| t.word(i).starts_with(s)));
    let mut out = Vec::new();
    // Dernier mot écarté : « son rdv d'entretien » écarte aussi « entretien ».
    let mut refused: Option<usize> = None;
    for i in 0..t.tok.len() {
        let w = t.word(i);
        if w.is_empty() {
            continue;
        }
        let mut b = i + 1;
        let known = match w {
            "rendez" => {
                b = if t.mark(i + 1, '-') { i + 3 } else { i + 2 };
                t.is(b - 1, &["vous"])
            }
            "check" => t.is(i + 1, &["up"]) || t.mark(i + 1, '-') && t.is(i + 2, &["up"]),
            // « Reserva antes del… » : un ordre.
            "reserva" => i > 0 && t.is(i - 1, &["su", "tu", "la", "de", "una"]) || t.word(i + 1).starts_with("confirm"),
            _ => STRONG.contains(&w) || confirmed && WEAK.contains(&w),
        };
        if !known {
            continue;
        }
        // « sans RDV », « pour prendre rendez-vous », « votre demande de RDV », « j'ai rdv ».
        let near = (i.saturating_sub(3)..i).filter(|&k| t.phrase[k] == t.phrase[i]);
        let before = |n: usize, words: &[&str]| i >= n && t.is(i - n, words);
        let not_ours = near.clone().any(|k| t.is(k, NOT_OURS))
            || t.is(b, &["request"])
            || refused.is_some_and(|k| i - k <= 4 && t.phrase[k] == t.phrase[i])
            // « les rdv de ce mardi » : une annonce générale.
            || before(1, &["les", "des"])
            // « Julien est en rdv », « le soleil sera au rdv ».
            || before(1, &["en", "au"]) && before(2, &["est", "sera", "seront", "suis", "serai"])
            // « le rdv de maman », « Maya's visa appointment ».
            || t.is(b, &["de", "d"]) && t.is(b + 1, &["maman", "papa", "mamie", "mamy", "papi", "papy", "mamita", "mama"])
            || !confirmed && near.clone().any(|k| k > 1 && t.word(k) == "s" && t.mark(k - 1, '\'') && !t.is(k - 2, &["today", "tomorrow", "it", "here", "that", "let"]))
            // « I have a super urgent appointment ».
            || !confirmed && (i.saturating_sub(6)..i).any(|k| t.phrase[k] == t.phrase[i] && t.is(k, &["i"]));
        if not_ours {
            refused = Some(i);
            continue;
        }
        // « J'ai rdv demain » : le sien.
        if near.clone().any(|k| t.is(k, &["ai"]) && k > 1 && t.is(k - 2, &["j"])) {
            continue;
        }
        // « Pré-réservation » : à confirmer.
        if i > 0 && (t.is(i - 1, &["pre"]) || i > 1 && t.mark(i - 1, '-') && t.is(i - 2, &["pre"])) {
            continue;
        }
        // « Rendez-vous jeudi à 19h en direct », « Rendez-vous en magasin », « ¡Cita este jueves! » en
        // début de phrase : un slogan, sauf dans un message de confirmation ou de rappel.
        let opens = i == 0 || t.phrase[i - 1] != t.phrase[i] || t.tok[i - 1] == Tok::Line || matches!(t.tok[i - 1], Tok::Mark(_));
        let slogan = (["rendez", "cita"].contains(&w) || w == "rdv" && t.is(b, &["sur", "en"]))
            && opens
            && (t.is(b, &["le", "des", "ce", "demain", "aujourd", "sur", "dans", "en", "este", "el"]) || weekday(t.word(b), &WEEKDAYS).is_some());
        if slogan && (!confirmed || t.any(&["stop"])) {
            continue;
        }
        // « Prochain RDV : www… » : un lien pour en prendre un.
        let after = if t.mark(b, ':') { b + 1 } else { b };
        if t.mark(after, CONTACT) {
            continue;
        }
        let kind = match w {
            "reunion" | "meeting" => Kind::Meeting,
            "reservation" | "booking" | "reserva" | "table" => Kind::Booking,
            _ => Kind::Appointment,
        };
        out.push((i, kind));
    }
    out
}

/// Le message entier n'annonce pas un rendez-vous.
fn vetoed(t: &Text, text: &str) -> bool {
    // « -30 % », publicité.
    let percent = (1..t.tok.len()).any(|i| t.mark(i, '%') && t.num(i - 1).is_some());
    let relay = (0..t.tok.len()).any(|i| {
        t.is(i, &["mondial", "black", "flash", "portes", "ventes", "vente"]) && t.is(i + 1, &["relay", "friday", "sale", "ouvertes", "flash", "privee", "privees"])
    });
    // « votre facture », mais pas « tout RDV non annulé sera facturé ».
    let bill = (0..t.tok.len()).any(|i| t.is(i, &["facture"]) && !(i > 0 && t.is(i - 1, &["sera", "etre", "est", "seront"])));
    // Prélèvement bancaire, mais pas « RDV prélèvement à jeun » ni « prélèvement sanguin ».
    let debit = (0..t.tok.len()).any(|i| {
        t.is(i, &["prelevement"]) && !t.is(i + 1, &["a", "sanguin"]) && !(i.saturating_sub(2)..i).any(|k| t.is(k, &["rdv", "vous"]))
    });
    if percent || relay || bill || debit || t.any(VETO) {
        return true;
    }
    let cancelled = (0..t.tok.len()).any(|i| {
        let near = |words: &[&str]| (i.saturating_sub(3)..i).any(|k| t.phrase[k] == t.phrase[i] && t.is(k, words));
        t.is(i, CANCELLED) && !near(NOT_CANCELLED)
            // « Annulation de votre RDV », mais pas « annulation gratuite », « en cas d'annulation ».
            || t.is(i, &["annulation", "cancellation", "cancelacion", "anulacion"]) && t.is(i + 1, &["de", "du", "of"]) && !near(&["en", "cas", "pour", "toute", "for", "any"])
            // « a dû annuler », « je dois reporter », « we have to reschedule ».
            || t.is(i, &["annuler", "cancel", "cancelar", "anular", "reporter", "decaler", "reschedule", "postpone", "aplazar"])
                && near(&["du", "dois", "devons", "doit", "regret", "regrettons", "regrette", "contraint", "contraints", "contrainte", "obliges", "oblige", "had", "must", "we", "tenido", "debemos"])
    });
    if cancelled {
        return true;
    }
    // « à confirmer par le salon », mais pas « pensez à confirmer ».
    let unsure = (0..t.tok.len()).any(|i| {
        t.is(i, &["a", "por", "non", "not"])
            && ["confirmer", "confirmar", "confirme", "confirmed"].contains(&t.word(i + 1))
            && !(i > 0 && t.is(i - 1, &["pensez", "invitons", "invite", "invites", "demandons", "oubliez"]))
    });
    // « en attente », mais pas « salle d'attente ».
    let waiting = (1..t.tok.len()).any(|i| t.is(i, &["attente"]) && t.is(i - 1, &["en"]));
    let shaky = t.any(&["incertain", "incertaine", "provisoire", "tentative", "eventuel", "eventuelle"]);
    // « votre demande de report pour le RDV du 19/03 ».
    let change = (0..t.tok.len()).any(|i| {
        t.is(i, &["demande", "solicitud", "request"])
            && t.is(i + 1, &["de", "d", "to"])
            && (i + 2..i + 4).any(|k| t.is(k, &["report", "annulation", "modification", "changement", "deplacement", "cambio", "cancelacion", "reschedule", "cancel", "change"]))
    });
    unsure || waiting || shaky || change || not_settled(t) || t.any(&["verification", "otp", "connexion", "authentification", "verificacion"]) && codes::find_code(text).is_some()
}

/// Rendez-vous sans garantie, d'un autre, ou message qui n'était pas pour nous.
fn not_settled(t: &Text) -> bool {
    (0..t.tok.len()).any(|i| {
        let next = |n: usize, words: &[&str]| t.is(i + n, words);
        let within = |n: usize, words: &[&str]| (i + 1..=i + n).any(|k| t.is(k, words));
        match t.word(i) {
            "liste" | "lista" | "waiting" | "wait" => within(3, &["attente", "espera", "list"]),
            // « peut-être », « pas encore », « ne vaut pas confirmation », « no estoy seguro ».
            "peut" => next(1, &["etre"]) || t.mark(i + 1, '-') && next(2, &["etre"]),
            "pas" => next(1, &["encore"]) || within(4, &["maintenir", "maintenu", "maintenue", "maintenus", "destine"]),
            "not" => next(1, &["yet"]) || within(4, &["intended", "sure"]),
            "vaut" => next(1, &["pas"]),
            "estoy" => within(3, &["seguro", "segura"]) && i > 0 && t.is(i - 1, &["no"]),
            // « Pré-réservation ».
            "pre" => within(2, &["reservation", "reserve", "reservee", "booking", "booked", "reserva"]),
            "prereservation" | "prereserva" => true,
            // « Demande de rdv enregistrée ».
            "demande" | "solicitud" => next(1, &["de"]) && within(4, &["rdv", "rendez", "consultation", "cita", "reservation", "reserva"]),
            "appointment" | "booking" => next(1, &["request"]),
            // « Ignore the previous alert », « erreur de numéro ».
            "ignore" | "ignorez" | "ignorer" => within(3, &["previous", "precedent", "dernier", "last", "anterior"]),
            "erreur" => within(2, &["numero", "destinataire"]),
            "wrong" => next(1, &["number"]),
            "mauvais" => next(1, &["numero"]),
            "tenez" => next(1, &["pas"]) && next(2, &["compte"]),
            "aucune" => next(1, &["presence"]),
            // Travaux de l'opérateur ou de la commune.
            "intervention" => within(2, &["reseau"]),
            // SMS transféré : « Tr: », « je te copie le SMS de… ».
            "tr" | "fwd" | "fw" => i == 0 && t.mark(1, ':'),
            "transfere" | "copie" | "forwarding" => i > 0 && t.is(i - 1, &["te", "vous", "am", "m"]),
            _ => false,
        }
    })
}

/// L'élément `a` est entre guillemets : le message en cite un autre.
fn quoted(t: &Text, a: usize) -> bool {
    let count = |c: &[char]| (0..a).filter(|&k| matches!(t.tok[k], Tok::Mark(m) if c.contains(&m))).count();
    count(&['"']) % 2 == 1 || count(&['«', '“']) > count(&['»', '”'])
}

enum Pair {
    None,
    Doubt,
    Time(Span<(u32, Option<u32>)>),
}

/// Heure qui va avec la date `n` : celle qui la suit, sinon celle qui la précède, sans autre date
/// entre elles ni fin de phrase.
fn time_of(t: &Text, dates: &[DateSpan], times: &[Span<(u32, Option<u32>)>], n: usize) -> Pair {
    let d = &dates[n];
    let near = |from: usize, to: usize| {
        let gap = from..to;
        gap.len() <= 12
            && !gap.clone().any(|k| t.ends_phrase(k) || t.mark(k, CONTACT))
            && !dates.iter().any(|x| gap.contains(&x.a))
    };
    let or = |from: usize, to: usize| (from..to).any(|k| t.is(k, &["ou", "or", "o"]));
    let after = times.iter().find(|x| x.a >= d.b && near(d.b, x.a));
    // Déjà prise par la date d'avant (« le 12/01 à 14h et le 13/01 »).
    let taken = |x: &Span<_>| n > 0 && dates[n - 1].b <= x.a && near(dates[n - 1].b, x.a);
    let before = times.iter().rfind(|x| x.b <= d.a && near(x.b, d.a) && !taken(x));
    let pair = match (before, after) {
        // « à 17h le 26/12 », suivi d'une autre heure plus loin.
        (Some(x), Some(y)) if d.a - x.b < y.a - d.b => Some((x, x.b, d.a)),
        (_, Some(y)) => Some((y, d.b, y.a)),
        (Some(x), None) => Some((x, x.b, d.a)),
        _ => None,
    };
    match pair {
        None => Pair::None,
        Some((_, from, to)) if or(from, to) => Pair::Doubt,
        Some((x, ..)) => Pair::Time(*x),
    }
}

/// Le créneau qui commence à `a` n'est pas celui du rendez-vous : date limite, heures
/// d'ouverture, ancienne date d'un rendez-vous déplacé.
fn skipped(t: &Text, a: usize, moved: Option<usize>) -> bool {
    let phrase = t.phrase[a];
    let mut k = a;
    // Le mot qui introduit le créneau, sans les articles.
    let intro = loop {
        if k == 0 || t.phrase[k - 1] != phrase {
            break None;
        }
        k -= 1;
        let filler = t.is(k, &["le", "la", "las", "les", "the", "el", "a", "au", "l", "d", "ce", "nous", "us", "at", "on"]) || matches!(t.tok[k], Tok::Mark(_) | Tok::Line);
        if !filler {
            break Some(k);
        }
    };
    // « Un créneau libre », mais pas l'enseigne « Roue Libre ».
    let opening = (0..t.tok.len()).any(|i| t.phrase[i] == phrase && t.is(i, OPENING) && !(t.is(i, &["libre"]) && t.raw[t.at[i].0].is_uppercase()));
    // « n'aura pas lieu ».
    if (1..t.tok.len()).any(|i| t.phrase[i] == phrase && t.is(i, &["lieu"]) && t.is(i - 1, &["pas"])) {
        return true;
    }
    // « Date limite pour… : lundi 19 avril à 18h ».
    if (0..a).any(|k| t.phrase[k] == phrase && t.is(k, &["limite", "deadline"])) || quoted(t, a) {
        return true;
    }
    if intro.is_some_and(|k| a - k <= 5 && t.is(k, DEADLINE)) || opening {
        return true;
    }
    let Some(m) = moved else { return false };
    // « Votre RDV du 12/01 à 14h est déplacé… », « déplacé du 12/01 à 14h… ».
    a < m || a > 0 && t.is(a - 1, &["du", "del", "from", "de"]) && t.phrase[m] == phrase
}

// ---------- Avec qui, et où ----------

/// « avec le Dr Moreau », « chez Salon Exemple », « with Dr. Lee ».
fn person(t: &Text) -> Option<String> {
    const TITLES: &[&str] = &["dr", "dra", "docteur", "doctor", "doctora", "mme", "m", "mr", "mrs", "ms", "me", "maitre"];
    for i in 0..t.tok.len() {
        let titled = t.is(i, &["dr", "dra", "docteur"]);
        if !titled && !t.is(i, &["avec", "chez", "with", "con"]) {
            continue;
        }
        let mut a = if titled { i } else { i + 1 };
        while t.is(a, &["le", "la", "l", "the", "el"]) || t.mark(a, '\'') {
            a += 1;
        }
        let (mut b, mut end, mut named) = (a, a, false);
        while b < t.tok.len() && b < a + 7 {
            let capital = !t.word(b).is_empty() && t.raw[t.at[b].0].is_uppercase();
            if t.is(b, TITLES) {
                // « Dr » seul ne nomme personne.
            } else if capital {
                named = true;
                end = b + 1;
            } else if !(t.mark(b, '.') && !t.ends_phrase(b)
                || matches!(t.tok[b], Tok::Mark('-' | '\'' | '&'))
                || t.is(b, &["de", "du", "des", "la", "et"]))
            {
                break;
            }
            b += 1;
        }
        // Un pronom ou un ordre en capitales n'est pas un nom.
        if named && !t.is(a, &["vous", "nous", "you", "us"]) {
            return Some(t.slice(a, end));
        }
    }
    None
}

/// Mots de début de message ou de ligne qui ne nomment personne.
const GENERIC: &[&str] = &[
    "bonjour", "bonsoir", "rappel", "info", "infos", "alerte", "confirmation", "reminder", "hello", "hi", "dear", "hola",
    "recordatorio", "aviso", "adresse", "lieu", "date", "heure", "merci", "message", "cher", "chere", "address", "location",
    "confirmado", "confirme", "important", "tel", "telephone",
];

/// Nom utilisable : court, sans mot passe-partout, date ni rendez-vous.
fn plain_name(t: &Text, a: usize, b: usize) -> Option<String> {
    let words = (a..b).filter(|&k| !t.word(k).is_empty()).count();
    let other = (a..b).any(|k| {
        t.is(k, GENERIC) || t.is(k, STRONG) || t.is(k, WEAK) || t.is(k, &["rendez", "votre", "your", "su", "vous"])
            || t.mark(k, CONTACT) || t.mark(k, ':') || matches!(t.tok[k], Tok::Num(_, 3..)) || weekday(t.word(k), &WEEKDAYS).is_some()
    });
    let s = t.slice(a, b).trim_end_matches(['.', ',', '!', ' ']).to_string();
    (!other && (1..=8).contains(&words) && (3..=60).contains(&s.chars().count())).then_some(s)
}

/// « Garage Martin : votre… ».
fn prefix(t: &Text) -> Option<String> {
    let end = (0..t.tok.len().min(9)).find(|&i| t.mark(i, ':'))?;
    let lines = (0..end).any(|i| t.tok[i] == Tok::Line || t.ends_phrase(i));
    if lines || end == 0 { None } else { plain_name(t, 0, end) }
}

/// Adresse du rendez-vous, et nom de l'établissement s'il est seul sur la ligne d'avant.
fn place(t: &Text, text: &str) -> (String, Option<String>) {
    const LABELS: &[&str] = &["adresse", "lieu", "address", "location", "direccion", "lugar"];
    let line_end = |i: usize| (i..t.tok.len()).find(|&k| t.tok[k] == Tok::Line).unwrap_or(t.tok.len());
    let clean = |s: String| s.trim_end_matches([' ', ',', '.', '-', '(', '|']).trim().to_string();
    // Fin de l'adresse : ligne, phrase, numéro de téléphone ou lien.
    let stop = |i: usize| {
        (i..line_end(i)).find(|&k| t.ends_phrase(k) || t.mark(k, CONTACT) || t.mark(k, '(') || t.is(k, &["tel", "telephone", "phone"])).unwrap_or(line_end(i))
    };
    for i in 0..t.tok.len() {
        let from = if t.is(i, LABELS) && t.mark(i + 1, ':') {
            i + 2
        } else if street(t, i, line_end(i)) {
            i
        } else {
            continue;
        };
        let mut b = stop(from);
        let mut s = clean(t.slice(from, b));
        // « 75011 Paris » sur la ligne suivante.
        if b == line_end(from) && t.num(b + 1).is_some_and(|n| n.1 == 5) && !t.word(b + 2).is_empty() && t.word(b + 2).len() > 1 {
            b = stop(b + 1);
            s = clean(t.slice(from, b)).split('\n').map(str::trim).collect::<Vec<_>>().join(", ");
        }
        if s.is_empty() || s.chars().count() > 120 {
            continue;
        }
        // Ligne précédente, si l'adresse commence la sienne.
        let venue = (i > 1 && t.tok[i - 1] == Tok::Line)
            .then(|| {
                let a = (0..i - 1).rfind(|&k| t.tok[k] == Tok::Line).map_or(0, |k| k + 1);
                plain_name(t, a, i - 1)
            })
            .flatten();
        return (s, venue);
    }
    let meeting = crate::media::web_links(text)
        .into_iter()
        .find(|l| ["meet.google.com/", "zoom.us/", "teams.microsoft.com/", "teams.live.com/", "whereby.com/"].iter().any(|h| l.contains(h)));
    (meeting.unwrap_or_default(), None)
}

/// Une adresse postale commence à `i` : « 12, rue des Lilas », « 120 Main St », « Calle Mayor 14 ».
fn street(t: &Text, i: usize, line: usize) -> bool {
    const FR: &[&str] = &["rue", "avenue", "av", "ave", "boulevard", "bd", "bld", "allee", "allees", "impasse", "chemin", "route", "quai", "square", "esplanade"];
    const EN: &[&str] = &["street", "st", "road", "rd", "avenue", "ave", "boulevard", "blvd", "lane", "ln", "drive", "way"];
    const ES: &[&str] = &["calle", "avenida", "avda", "plaza", "paseo", "carretera"];
    if t.is(i, ES) {
        return (i + 1..line.min(i + 7)).any(|k| t.num(k).is_some_and(|n| n.1 <= 4));
    }
    // Ni la suite d'une date ou d'un nombre, ni un nombre de plus de 4 chiffres.
    if t.num(i).is_none_or(|n| n.1 > 4) || i > 0 && t.glued(i - 1) && t.mark(i - 1, '/') {
        return false;
    }
    let mut j = i + 1;
    while t.is(j, &["bis", "ter"]) || t.mark(j, ',') {
        j += 1;
    }
    if t.is(j, FR) || t.is(j, &["place"]) && t.is(j + 1, &["de", "du", "des", "d", "saint", "la"]) {
        return true;
    }
    // Anglais : un à trois mots en capitales, puis la voie.
    (j..line.min(j + 4))
        .take_while(|&k| !t.word(k).is_empty() && t.raw[t.at[k].0].is_uppercase())
        .any(|k| k > j && t.is(k, EN))
}

// ---------- Vers l'agenda ----------

/// Durée donnée au rendez-vous quand le message n'en dit rien.
const DEFAULT_LENGTH: Duration = Duration::hours(1);

/// Rendez-vous prêt pour l'agenda.
pub struct Entry {
    pub title: String,
    pub place: String,
    /// Le message entier.
    pub details: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// `sender` : nom de la conversation, pour le titre quand le message ne dit pas avec qui.
/// Les heures sont celles de ce PC ; envoyées en temps universel, elles restent justes sur un
/// téléphone réglé sur un autre fuseau.
pub fn entry(e: &Event, sender: &str, message: &str) -> Option<Entry> {
    let utc = |d: NaiveDateTime| Local.from_local_datetime(&d).earliest().map(|d| d.with_timezone(&Utc));
    let start = utc(e.start)?;
    let kind = crate::i18n::tr(match e.kind {
        Kind::Appointment => "Appointment",
        Kind::Meeting => "Meeting",
        Kind::Booking => "Booking",
    });
    let who = if !e.who.is_empty() {
        e.who.as_str()
    } else if sender.chars().any(char::is_alphabetic) {
        sender
    } else {
        ""
    };
    Some(Entry {
        title: if who.is_empty() { kind.to_string() } else { format!("{kind} – {who}") },
        place: e.place.clone(),
        details: message.trim().to_string(),
        start,
        end: e.end.and_then(utc).unwrap_or(start + DEFAULT_LENGTH),
    })
}

fn stamp(d: DateTime<Utc>) -> String {
    d.format("%Y%m%dT%H%M%SZ").to_string()
}

impl Entry {
    /// Page de Google Agenda préremplie ; rien n'est enregistré avant d'y cliquer sur « Enregistrer ».
    pub fn google_url(&self) -> Option<String> {
        /// Windows n'ouvre pas les adresses de plus de 2 083 caractères.
        const MAX: usize = 2000;
        let mut details: Vec<char> = self.details.chars().collect();
        loop {
            let text: String = details.iter().collect();
            let dates = format!("{}/{}", stamp(self.start), stamp(self.end));
            let mut params = vec![("action", "TEMPLATE"), ("text", &self.title), ("dates", &dates), ("details", &text)];
            if !self.place.is_empty() {
                params.push(("location", &self.place));
            }
            let url = reqwest::Url::parse_with_params("https://calendar.google.com/calendar/render", &params).ok()?;
            if url.as_str().len() <= MAX || details.is_empty() {
                return Some(url.into());
            }
            details.truncate(details.len() * 9 / 10);
        }
    }

    /// Fichier d'agenda (RFC 5545). `id` : du message, pour qu'un second ajout remplace le premier.
    pub fn ics(&self, id: &str, now: DateTime<Utc>) -> String {
        let escape = |s: &str| s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\r', "").replace('\n', "\\n");
        let id: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
        let mut lines = vec![
            "BEGIN:VCALENDAR".to_string(),
            "VERSION:2.0".into(),
            "PRODID:-//RCSTalk//RCSTalk//EN".into(),
            "METHOD:PUBLISH".into(),
            "BEGIN:VEVENT".into(),
            format!("UID:{id}-{}@rcstalk", stamp(self.start)),
            format!("DTSTAMP:{}", stamp(now)),
            format!("DTSTART:{}", stamp(self.start)),
            format!("DTEND:{}", stamp(self.end)),
            format!("SUMMARY:{}", escape(&self.title)),
        ];
        if !self.place.is_empty() {
            lines.push(format!("LOCATION:{}", escape(&self.place)));
        }
        lines.push(format!("DESCRIPTION:{}", escape(&self.details)));
        lines.extend(["END:VEVENT".into(), "END:VCALENDAR".into()]);
        lines.iter().map(|l| fold_line(l) + "\r\n").collect()
    }
}

/// Lignes de 75 octets au plus, la suite commençant par une espace.
fn fold_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut n = 0;
    for ch in line.chars() {
        if n + ch.len_utf8() > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(ch);
        n += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests;
