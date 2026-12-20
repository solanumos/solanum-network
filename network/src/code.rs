use qrcode::{Color, EcLevel, QrCode};

const QUIET: usize = 2;

pub type Code = Vec<Vec<bool>>;

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for letter in text.chars() {
        if matches!(letter, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

pub fn wifi(name: &str, password: Option<&str>, hidden: bool) -> Result<Code, String> {
    let mut text = match password {
        Some(password) => format!("WIFI:T:WPA;S:{};P:{};", escaped(name), escaped(password)),
        None => format!("WIFI:T:nopass;S:{};", escaped(name)),
    };
    if hidden {
        text.push_str("H:true;");
    }
    text.push(';');
    let code =
        QrCode::with_error_correction_level(text, EcLevel::L).map_err(|error| error.to_string())?;
    let dark = |colour: &Color| *colour == Color::Dark;
    let colours = code.to_colors();
    let rows = colours.chunks(code.width());
    Ok(rows.map(|row| row.iter().map(dark).collect()).collect())
}

pub fn digits(code: &Code) -> Vec<String> {
    let digit = |dark: &bool| if *dark { '1' } else { '0' };
    code.iter()
        .map(|row| row.iter().map(digit).collect())
        .collect()
}

pub fn halves(code: &Code) -> Vec<String> {
    let size = code.len() + 2 * QUIET;
    let light = |x: usize, y: usize| {
        let row = y.checked_sub(QUIET).and_then(|y| code.get(y));
        let dark = row
            .zip(x.checked_sub(QUIET))
            .and_then(|(row, x)| row.get(x));
        !dark.copied().unwrap_or(false)
    };
    let cell = |x: usize, y: usize| match (light(x, y), light(x, y + 1)) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    };
    (0..size)
        .step_by(2)
        .map(|y| (0..size).map(|x| cell(x, y)).collect())
        .collect()
}
