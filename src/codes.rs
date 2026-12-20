//! Codes à usage unique (validation, connexion, 2FA) repérés dans les SMS reçus, pour
//! les copier d'un clic. Rien n'est envoyé ni gardé : la recherche se fait à l'affichage.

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
