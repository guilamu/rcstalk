//! Codes à usage unique (validation, connexion, 2FA), adresses e-mail et numéros de
//! téléphone repérés dans les messages, pour les copier d'un clic. Rien n'est envoyé ni
//! gardé : la recherche se fait à l'affichage.

/// Mots qui annoncent un code (texte en minuscules, sans accents).
const KEYWORDS: &[&str] = &[
    "code", "otp", "verif", "password", "passcode", "mot de passe", "pin", "2fa", "one-time",
    "one time", "usage unique", "authenti", "login", "sign in", "sign-in", "connexion", "codigo",
    "clave", "contrasena", "token", "jeton", "cle ", "key",
];

/// Le code à usage unique du message, sans séparateurs (`None` s'il n'y en a pas).
///
/// Il faut un mot qui annonce un code (« code », « vérification », « OTP »…) et un nombre
/// de 4 à 8 chiffres, éventuellement en deux groupes (« 123 456 », « 123-456 »), qui ne
/// soit ni une date, ni une heure, ni un montant, ni un morceau de numéro de téléphone.
/// S'il y en a plusieurs, c'est le plus proche d'un mot annonciateur qui est retenu.
pub fn find_code(text: &str) -> Option<String> {
    // La plupart des messages : pas assez de chiffres, rien à analyser.
    if digits_in(text) < 4 {
        return None;
    }
    let chars: Vec<char> = text.chars().map(fold).collect();
    let lower: String = chars.iter().collect();
    // Positions (en caractères) des mots annonciateurs.
    let mut keys = Vec::new();
    for k in KEYWORDS {
        let mut from = 0;
        while let Some(i) = lower[from..].find(k) {
            let byte = from + i;
            let pos = lower[..byte].chars().count();
            // Début de mot seulement (« pin » pas dans « sapin »).
            if pos == 0 || !chars[pos - 1].is_alphanumeric() {
                keys.push(pos);
            }
            from = byte + k.len();
        }
    }
    if keys.is_empty() {
        return None;
    }
    let mut best: Option<(usize, String)> = None;
    for (start, end, code) in candidates(&chars) {
        let dist = keys
            .iter()
            .map(|&k| if k <= start { start - k } else { (k - end) * 3 })
            .min()
            .unwrap_or(usize::MAX);
        if best.as_ref().is_none_or(|(d, _)| dist < *d) {
            best = Some((dist, code));
        }
    }
    best.map(|(_, c)| c)
}

/// Code affiché en deux groupes quand il est assez long : « 426 980 », « 1234 5678 »,
/// « 123 4567 » ; tel quel en dessous de 6 chiffres.
pub fn group(code: &str) -> String {
    let n = code.chars().count();
    if n < 6 {
        return code.to_string();
    }
    let (a, b): (String, String) = (code.chars().take(n / 2).collect(), code.chars().skip(n / 2).collect());
    format!("{a} {b}")
}

/// Premier e-mail ou numéro de téléphone de `s` : (début, fin) en octets, et la valeur à
/// copier (le numéro sans espaces, points, tirets ni parenthèses).
pub fn find_contact(s: &str) -> Option<(usize, usize, String)> {
    // Ni arobase, ni les 9 chiffres du plus court des numéros : rien à analyser.
    if !s.contains('@') && digits_in(s) < 9 {
        return None;
    }
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let byte_end = |k: usize| chars.get(k).map_or(s.len(), |&(b, _)| b);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].1;
        let prev = i.checked_sub(1).map(|k| chars[k].1);
        let starts_word = prev.is_none_or(|p| !p.is_alphanumeric() && !"._%+-@/".contains(p));
        // E-mail : il commence au début d'un mot et a un @ un peu plus loin.
        if starts_word && is_local(c) {
            if let Some(end) = email_end(&chars, i) {
                let (a, b) = (chars[i].0, byte_end(end));
                return Some((a, b, s[a..b].to_string()));
            }
        }
        // Numéro : « + » ou « 0 » ou « ( » en début de mot.
        // (Pas la suite d'un nombre : « FR76 3000 0112… », « 1 250 000 ».)
        let after_number = i >= 2 && matches!(chars[i - 1].1, ' ' | '.' | '-' | '\u{a0}') && chars[i - 2].1.is_ascii_digit();
        if (c == '+' || c == '0' || c == '(')
            && !after_number
            && prev.is_none_or(|p| !p.is_alphanumeric() && p != '+' && p != '/' && p != '.' && p != ',')
        {
            if let Some((end, value)) = phone_end(&chars, i) {
                return Some((chars[i].0, byte_end(end), value));
            }
        }
        i += 1;
    }
    None
}

fn digits_in(s: &str) -> usize {
    s.bytes().filter(u8::is_ascii_digit).count()
}

fn is_local(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._%+-".contains(c)
}

/// Fin (exclue, en caractères) d'un e-mail commençant à `i`.
fn email_end(c: &[(usize, char)], i: usize) -> Option<usize> {
    let mut j = i;
    while j < c.len() && is_local(c[j].1) {
        j += 1;
    }
    if j == i || j >= c.len() || c[j].1 != '@' || c[i].1 == '.' {
        return None;
    }
    let dom = j + 1;
    let mut k = dom;
    while k < c.len() && (c[k].1.is_alphanumeric() || c[k].1 == '.' || c[k].1 == '-') {
        k += 1;
    }
    // Point final de phrase.
    while k > dom && matches!(c[k - 1].1, '.' | '-') {
        k -= 1;
    }
    let domain: String = c[dom..k].iter().map(|&(_, ch)| ch).collect();
    let tld = domain.rsplit('.').next().unwrap_or("");
    if !domain.contains('.') || domain.starts_with('.') || domain.contains("..") || tld.chars().count() < 2
        || !tld.chars().all(|ch| ch.is_alphabetic())
    {
        return None;
    }
    Some(k)
}

/// Fin (exclue, en caractères) et chiffres d'un numéro commençant à `i` : groupes de
/// chiffres séparés par une espace, un point, un tiret ou des parenthèses, 9 à 15 chiffres
/// en tout, commençant par « + », « 0 » ou « ( ».
fn phone_end(c: &[(usize, char)], i: usize) -> Option<(usize, String)> {
    let mut value = String::new();
    let mut j = i;
    if c[j].1 == '+' {
        value.push('+');
        j += 1;
    }
    let mut digits = 0;
    let mut last_digit = j;
    let mut open = false;
    while j < c.len() {
        let ch = c[j].1;
        if ch.is_ascii_digit() {
            value.push(ch);
            digits += 1;
            j += 1;
            last_digit = j;
        } else if ch == '(' && value.starts_with('+') && digits > 0 && c.get(j + 1).is_some_and(|x| x.1 == '0') && c.get(j + 2).is_some_and(|x| x.1 == ')') {
            // « +33 (0)1 23… » : le 0 entre parenthèses ne se compose pas depuis l'étranger.
            j += 3;
            last_digit = j;
        } else if ch == '(' && !open && j + 1 < c.len() && c[j + 1].1.is_ascii_digit() {
            open = true;
            j += 1;
        } else if ch == ')' && open {
            open = false;
            j += 1;
        } else if matches!(ch, ' ' | '.' | '-' | '\u{a0}') && j + 1 < c.len() && (c[j + 1].1.is_ascii_digit() || c[j + 1].1 == '(') && j > i {
            j += 1;
        } else {
            break;
        }
    }
    let end = if c.get(last_digit).is_some_and(|&(_, ch)| ch == ')') { last_digit + 1 } else { last_digit };
    if !(9..=15).contains(&digits) {
        return None;
    }
    // Collé à une lettre ou suivi d'une unité : pas un numéro.
    if c.get(end).is_some_and(|&(_, ch)| ch.is_alphanumeric() || matches!(ch, '€' | '$' | '%' | '£')) {
        return None;
    }
    // Montant ou référence : un numéro commence par « + », « 0 » ou « ( ».
    let first = c[i].1;
    if first == '(' && !value.starts_with('0') && !value.starts_with('+') && digits != 10 {
        return None;
    }
    Some((end, value))
}

/// Nombres plausibles : (début, fin, chiffres), en positions de caractères.
fn candidates(c: &[char]) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_digit() || (i > 0 && c[i - 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let start = i;
        let mut digits = String::new();
        let mut groups = 0;
        let mut j = i;
        loop {
            let g = j;
            while j < c.len() && c[j].is_ascii_digit() {
                digits.push(c[j]);
                j += 1;
            }
            groups += 1;
            let len = j - g;
            // Un second groupe de 3 ou 4 chiffres après une espace ou un tiret.
            if groups == 1
                && (3..=4).contains(&len)
                && j + 1 < c.len()
                && (c[j] == ' ' || c[j] == '-')
                && c[j + 1].is_ascii_digit()
            {
                let mut n = j + 1;
                while n < c.len() && c[n].is_ascii_digit() {
                    n += 1;
                }
                if n - (j + 1) == len && (n >= c.len() || !c[n].is_ascii_digit()) && !continues(c, n) {
                    j += 1;
                    continue;
                }
            }
            break;
        }
        let end = j;
        i = end;
        if !(4..=8).contains(&digits.len()) || !clean_before(c, start) || continues(c, end) {
            continue;
        }
        out.push((start, end, digits));
    }
    out
}

/// Ce qui précède le nombre : pas une lettre collée (sauf « G-123456 »), pas un « + »
/// d'indicatif, pas un séparateur de date ou de décimale.
fn clean_before(c: &[char], start: usize) -> bool {
    let Some(&p) = start.checked_sub(1).and_then(|k| c.get(k)) else { return true };
    if p.is_alphanumeric() || p == '+' || p == '€' || p == '$' || p == '£' {
        return false;
    }
    let pp = start.checked_sub(2).and_then(|k| c.get(k)).copied();
    if matches!(p, '/' | '.' | ',' | ':' | 'h') && pp.is_some_and(|x| x.is_ascii_digit()) {
        return false;
    }
    // Suite d'un numéro de téléphone (« 01 23 45 67 89 »).
    if p == ' ' && pp.is_some_and(|x| x.is_ascii_digit()) {
        return false;
    }
    true
}

/// Le nombre continue (date, heure, décimale, montant, unité, lettre collée).
fn continues(c: &[char], end: usize) -> bool {
    let Some(&n) = c.get(end) else { return false };
    if n.is_alphanumeric() || matches!(n, '€' | '$' | '£' | '%') {
        return true;
    }
    let nn = c.get(end + 1).copied();
    if matches!(n, '/' | '.' | ',' | ':') && nn.is_some_and(|x| x.is_ascii_digit()) {
        return true;
    }
    // Suite d'un numéro (« 0123 45 67 »), ou montant (« 1200 € », « 25 EUR »).
    if n == ' ' {
        if nn.is_some_and(|x| x.is_ascii_digit() || matches!(x, '€' | '$' | '£' | '%')) {
            return true;
        }
        let word: String = c[end + 1..].iter().take(4).collect();
        if word.starts_with("eur") || word.starts_with("usd") {
            return true;
        }
    }
    false
}

/// Minuscule sans accent, un caractère pour un caractère (les positions restent justes).
fn fold(ch: char) -> char {
    let ch = ch.to_lowercase().next().unwrap_or(ch);
    match ch {
        'à' | 'â' | 'ä' | 'á' | 'ã' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'î' | 'ï' | 'í' | 'ì' => 'i',
        'ô' | 'ö' | 'ó' | 'ò' | 'õ' => 'o',
        'û' | 'ü' | 'ú' | 'ù' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        '\u{a0}' | '\u{202f}' => ' ',
        '‑' | '–' => '-',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::find_code;

    #[test]
    fn codes_trouves() {
        let cas = [
            ("FNEC FP-FO : votre code est 634714, valable 10 minutes. Ne le communiquez à personne. Ne pas répondre.", "634714"),
            ("G-482913 is your Google verification code.", "482913"),
            ("Your verification code is 123 456", "123456"),
            ("Votre code de connexion : 482-913", "482913"),
            ("Code de vérification Doctolib : 5821", "5821"),
            ("Tu código de verificación es 90817263", "90817263"),
            ("Votre code 4821. Montant de l'achat : 1200 €.", "4821"),
            ("<#> 827364 est votre code WhatsApp. abc123xyz", "827364"),
            ("Votre mot de passe temporaire est 77421903", "77421903"),
            ("Code\u{a0}: 246810", "246810"),
        ];
        for (sms, code) in cas {
            assert_eq!(find_code(sms).as_deref(), Some(code), "{sms}");
        }
    }

    #[test]
    fn contacts() {
        let f = |s: &str| super::find_contact(s).map(|(a, b, v)| (s[a..b].to_string(), v));
        assert_eq!(f("Écrivez à jean.dupont@fo-fnecfp.fr."), Some(("jean.dupont@fo-fnecfp.fr".into(), "jean.dupont@fo-fnecfp.fr".into())));
        assert_eq!(f("Appelle-moi au 06 12 34 56 78 stp"), Some(("06 12 34 56 78".into(), "0612345678".into())));
        assert_eq!(f("Tél. : 06.12.34.56.78"), Some(("06.12.34.56.78".into(), "0612345678".into())));
        assert_eq!(f("Numéro +33 6 12 34 56 78, merci"), Some(("+33 6 12 34 56 78".into(), "+33612345678".into())));
        assert_eq!(f("+33 (0)1 23 45 67 89"), Some(("+33 (0)1 23 45 67 89".into(), "+33123456789".into())));
        assert_eq!(f("(206) 555-0142 is my number"), Some(("(206) 555-0142".into(), "2065550142".into())));
        assert_eq!(f("Contact : 0612345678"), Some(("0612345678".into(), "0612345678".into())));
        for s in [
            "Votre code est 634714",
            "Le 2026-12-20 à 14h30",
            "Total : 1 250 000 €",
            "Commande 123456789 expédiée",
            "IBAN FR76 3000 6000 0112 3456 7890 189",
            "Voir https://exemple.fr/a@b",
            "un @ seul, et a@b",
            "version 0.1.7",
        ] {
            assert_eq!(f(s), None, "{s}");
        }
    }

    #[test]
    fn groupes() {
        assert_eq!(super::group("426980"), "426 980");
        assert_eq!(super::group("12345678"), "1234 5678");
        assert_eq!(super::group("1234567"), "123 4567");
        assert_eq!(super::group("4821"), "4821");
    }

    #[test]
    fn pas_de_code() {
        let cas = [
            "On se voit le 12/01 à 14h30 ?",
            "Appelle-moi au 06 12 34 56 78",
            "Rendez-vous vendredi 2026, salle 1204",
            "Le code promo SOLDES20 vous offre 20 %",
            "Votre code client est le +33612345678",
            "Le sapin 2026 est arrivé",
            "Montant du code de réduction : 1250,50 €",
        ];
        for sms in cas {
            assert_eq!(find_code(sms), None, "{sms}");
        }
    }
}
