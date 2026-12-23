//! The pixel-art beaver and the woodpile of running sessions.
//!
//! The picture is a grid of pixels. Each terminal cell shows two pixels stacked:
//! the top one as the foreground of '▀', the bottom one as its background.

pub const PIXEL_WIDTH: usize = 40;
pub const PIXEL_HEIGHT: usize = 26;
pub const CELL_ROWS: usize = PIXEL_HEIGHT / 2;

/// How many session logs fit in the pile; the rest are only counted in the legend.
pub const MAX_PILE_LOGS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reaction {
    None,
    Love,
    Talk,
    /// Sometimes, instead of hearts, when a session finishes.
    Dance,
    /// At its own joke, when you press `j`.
    Laugh,
}

pub struct PileLog {
    pub is_busy: bool,
    pub is_waiting: bool,
}

pub struct FrameInput<'a> {
    pub tick: u64,
    pub reaction: Reaction,
    pub reaction_age: u64,
    pub is_sleeping: bool,
    /// A usage limit is at 100%: the beaver is worn out until it resets. Beats every other state.
    pub is_exhausted: bool,
    pub is_working: bool,
    /// A session asked a question or needs permission. Beats working and sleeping:
    /// the beaver stops and looks at you, because nothing goes on until you answer.
    pub is_waiting: bool,
    pub logs: &'a [PileLog],
}

/// One palette key per pixel, or `None` for an empty pixel.
pub type Canvas = Vec<Vec<Option<char>>>;

/// The chewing animation loops over this many steps: the log shrinks, then a new one comes.
const WORK_FRAMES: u64 = 16;

/// Left half of the beaver (10 pixels). The right half is its mirror.
/// X marks the eye, m the teeth; both are filled per frame.
const HALF_SPRITE: [&str; 19] = [
    "...DD.....",
    "..DBBD....",
    "..DBBBDDDD",
    ".DBBBBBBBB",
    ".DBBXXBBBB",
    ".DBBXXBBBB",
    ".DBBBBBBLL",
    ".DBBBBBLLN",
    ".DBBBBBLLL",
    "..DBBBBBLm",
    "..DBBBBBBm",
    "...DDBBBBB",
    "..DBBBBBBB",
    ".DBBBLLLLL",
    ".DBBLLLLLL",
    ".DBBLLLLLL",
    ".DBBBLLLLL",
    "..DBBBBBBB",
    "...DDD....",
];

const TAIL: [&str; 5] = [
    "..TTTTT..",
    ".TtTtTtT.",
    "TTtTtTtTT",
    ".TtTtTtT.",
    "..TTTTT..",
];

/// A log seen from the side, cut end on the right. e = end, r = ring.
/// Short, so the pile sits close to the beaver and the Usage panel gets the width.
const LOG: [&str; 3] = ["KKKKKee.", "YYYYerre", "KKKKKee."];

/// Where the pile starts: two pixels right of the tail tip (x = 29 when the beaver sways),
/// so the wagging tail never touches a log.
const PILE_LEFT: i32 = 31;

const HEART: [&str; 4] = ["PP.PP", "PPPPP", ".PPP.", "..P.."];

/// An eighth note: head bottom left, stem and flag on the right.
const NOTE: [&str; 5] = ["..QQ", "..Q.", "..Q.", "QQQ.", "QQQ."];

/// "HA", laughed beside the head.
const HA: [&str; 5] = ["J.J..J.", "J.J.J.J", "JJJ.JJJ", "J.J.J.J", "J.J.J.J"];

/// A question mark, beside the head while a session waits for you.
const QUESTION: [&str; 6] = [".AA.", "A..A", "...A", "..A.", "....", "..A."];

/// A sweat drop.
const DROP: [&str; 3] = [".S.", "SSS", ".S."];

const LETTER_Z: [&str; 4] = ["ZZZZ", "..Z.", ".Z..", "ZZZZ"];

/// The color of a palette key, as (red, green, blue).
pub fn color_of(key: char) -> Option<(u8, u8, u8)> {
    let rgb = match key {
        'D' => 0x4a2c14, // outline
        'B' => 0x8b5a2b, // fur
        'L' => 0xc8955c, // muzzle and belly
        'N' => 0x1e120a, // nose
        'E' => 0x111111, // eye
        'W' => 0xffffff, // teeth, eye shine
        'M' => 0x2b1408, // open mouth
        'T' => 0x3b2414, // tail
        't' => 0x5e3d22, // tail pattern
        'P' => 0xe0245e, // heart
        'Z' => 0x9fc5e8, // sleep letters
        'Q' => 0xc39bff, // music notes
        'S' => 0x7ec8ff, // sweat drop
        'A' => 0xff5fd7, // question mark, and the ring of a waiting session's log
        'J' => 0xffd34d, // laughing "HA"
        'Y' => 0xc08040, // log wood
        'y' => 0x7a4a20, // log ring
        'C' => 0xe0b87a, // wood chips
        'K' => 0x6b4423, // bark
        'o' => 0xe8c890, // cut end of a log
        'R' => 0x9a6a3a, // ring in the cut end
        'G' => 0xffa21f, // glowing ring, busy session
        'g' => 0xffd27f, // glowing ring, bright step
        _ => return None,
    };
    let red = ((rgb >> 16) & 0xff) as u8;
    let green = ((rgb >> 8) & 0xff) as u8;
    let blue = (rgb & 0xff) as u8;
    Some((red, green, blue))
}

fn new_canvas() -> Canvas {
    vec![vec![None; PIXEL_WIDTH]; PIXEL_HEIGHT]
}

fn set_pixel(canvas: &mut Canvas, x: i32, y: i32, key: char) {
    if key == '.' {
        return;
    }
    if x < 0 || y < 0 || x >= PIXEL_WIDTH as i32 || y >= PIXEL_HEIGHT as i32 {
        return;
    }
    canvas[y as usize][x as usize] = Some(key);
}

fn set_pixel_if_empty(canvas: &mut Canvas, x: i32, y: i32, key: char) {
    if x < 0 || y < 0 || x >= PIXEL_WIDTH as i32 || y >= PIXEL_HEIGHT as i32 {
        return;
    }
    if canvas[y as usize][x as usize].is_some() {
        return;
    }
    set_pixel(canvas, x, y, key);
}

fn stamp(canvas: &mut Canvas, sprite: &[&str], left: i32, top: i32) {
    for (y, line) in sprite.iter().enumerate() {
        for (x, key) in line.chars().enumerate() {
            set_pixel(canvas, left + x as i32, top + y as i32, key);
        }
    }
}

/// Eye pixels for the left eye: [top-left, top-right, bottom-left, bottom-right].
/// The right eye mirrors them.
fn eye_pixels(input: &FrameInput) -> [char; 4] {
    if input.is_exhausted {
        // Half closed: heavy lids on top, pupils below.
        return ['D', 'D', 'E', 'E'];
    }
    if input.is_waiting {
        // Wide awake and looking at you: no blink, no looking around.
        return ['W', 'E', 'E', 'E'];
    }
    if input.is_sleeping {
        return ['B', 'B', 'D', 'D'];
    }
    if input.is_working {
        return ['D', 'D', 'E', 'E'];
    }
    if input.reaction == Reaction::Love {
        return ['P', 'P', 'P', 'P'];
    }
    if input.reaction == Reaction::Talk {
        return ['E', 'E', 'B', 'B'];
    }
    if is_laughing(input) {
        // Squeezed shut: a dark line on top, like ^ ^.
        return ['D', 'D', 'B', 'B'];
    }
    // A short blink about every five seconds.
    if input.tick % 17 == 0 {
        return ['B', 'B', 'D', 'D'];
    }
    // Now and then it looks around.
    let look = (input.tick / 20) % 6;
    if look == 4 {
        return ['E', 'W', 'E', 'E'];
    }
    ['W', 'E', 'E', 'E']
}

/// Teeth pixels: [upper, lower].
fn teeth_pixels(input: &FrameInput) -> [char; 2] {
    if input.is_sleeping || input.is_exhausted {
        return ['W', 'L'];
    }
    if input.is_working {
        if input.tick % 2 == 0 {
            return ['W', 'W'];
        }
        return ['W', 'M'];
    }
    if is_laughing(input) {
        // Mouth wide open the whole time.
        return ['W', 'M'];
    }
    let is_singing = input.reaction == Reaction::Talk || is_dancing(input);
    if is_singing && input.tick % 2 == 0 {
        return ['W', 'M'];
    }
    ['W', 'W']
}

fn draw_beaver(canvas: &mut Canvas, input: &FrameInput, left: i32, top: i32) {
    let eyes = eye_pixels(input);
    let teeth = teeth_pixels(input);

    // Tail first, so the body covers where they meet. It wags up and down.
    let mut tail_top = top + 13;
    let mut wag_step = input.tick / 2;
    if is_dancing(input) {
        wag_step = input.tick;
    }
    let tail_is_still = input.is_sleeping || input.is_exhausted;
    if !tail_is_still && wag_step % 2 == 1 {
        tail_top = top + 14;
    }
    stamp(canvas, &TAIL, left + 18, tail_top);

    for (y, half) in HALF_SPRITE.iter().enumerate() {
        for (x, key) in half.chars().enumerate() {
            let x = x as i32;
            let y_pos = top + y as i32;
            if key == 'X' {
                let is_top = y == 4;
                let is_left = x == 4;
                let index = match (is_top, is_left) {
                    (true, true) => 0,
                    (true, false) => 1,
                    (false, true) => 2,
                    (false, false) => 3,
                };
                // The right eye mirrors the left, so swap the shine side.
                let mirror_index = [1, 0, 3, 2][index];
                set_pixel(canvas, left + x, y_pos, eyes[index]);
                set_pixel(canvas, left + 19 - x, y_pos, eyes[mirror_index]);
                continue;
            }
            let mut pixel = key;
            if key == 'm' {
                if y == 9 {
                    pixel = teeth[0];
                } else {
                    pixel = teeth[1];
                }
            }
            set_pixel(canvas, left + x, y_pos, pixel);
            set_pixel(canvas, left + 19 - x, y_pos, pixel);
        }
    }
}

fn draw_effects(canvas: &mut Canvas, input: &FrameInput, left: i32, top: i32) {
    if input.is_exhausted {
        // A sweat drop runs down beside the head, then starts again.
        let fall = ((input.tick / 2) % 4) as i32;
        stamp(canvas, &DROP, left + 21, top + 2 + fall);
        return;
    }
    if input.is_working {
        // A log in front of the belly that the beaver chews shorter, then a new one.
        let work_frame = input.tick % WORK_FRAMES;
        let length = (16 - (work_frame * 16 / WORK_FRAMES) as i32).max(2);
        let start = left + 10 - length / 2;
        for x in 0..length {
            set_pixel(canvas, start + x, top + 14, 'Y');
            set_pixel(canvas, start + x, top + 15, 'Y');
        }
        set_pixel(canvas, start + length - 1, top + 14, 'y');
        set_pixel(canvas, start + length - 1, top + 15, 'y');
        // Chips fly in the empty space around the head.
        let spots: [(i32, i32); 8] = [
            (0, 9),
            (21, 8),
            (1, 12),
            (22, 11),
            (5, 2),
            (14, 3),
            (24, 6),
            (0, 5),
        ];
        for i in 0..3u64 {
            let spot = spots[((input.tick + i * 3) % spots.len() as u64) as usize];
            let bounce = (input.tick % 2) as i32;
            set_pixel_if_empty(canvas, left + spot.0, top - 2 + spot.1 - bounce, 'C');
        }
        return;
    }
    if input.is_waiting {
        // The question mark bobs a little, so it catches the eye.
        let bob = ((input.tick / 2) % 2) as i32;
        stamp(canvas, &QUESTION, left + 22, top + 1 - bob);
        return;
    }
    if input.is_sleeping {
        let drift = ((input.tick / 3) % 4) as i32;
        stamp(canvas, &LETTER_Z, left + 20, top + 2 - drift);
        if drift >= 2 {
            stamp(canvas, &LETTER_Z, left + 25, top - 4 + (drift - 2));
        }
        return;
    }
    if is_dancing(input) {
        // Two notes keep floating up and starting again, half a loop apart.
        let first_rise = (input.reaction_age % 6) as i32;
        let second_rise = ((input.reaction_age + 3) % 6) as i32;
        stamp(canvas, &NOTE, left + 21, top + 4 - first_rise);
        stamp(canvas, &NOTE, left + 26, top + 7 - second_rise);
        return;
    }
    if is_laughing(input) {
        // "HA" shakes with the beaver; a second, higher "HA" follows.
        let shake = (input.tick % 2) as i32;
        stamp(canvas, &HA, left + 21, top + 5 - shake);
        if input.reaction_age >= 2 {
            stamp(canvas, &HA, left + 22, top - 2 + shake);
        }
        return;
    }
    if input.reaction == Reaction::Love {
        let rise = input.reaction_age.min(6) as i32;
        stamp(canvas, &HEART, left + 21, top + 6 - rise);
        if rise >= 2 {
            stamp(canvas, &HEART, left + 26, top + 9 - rise);
        }
    }
}

/// The woodpile right of the beaver: one log per running session, bottom up.
fn draw_woodpile(canvas: &mut Canvas, input: &FrameInput) {
    let bottom = PIXEL_HEIGHT as i32 - 1;
    for (i, log) in input.logs.iter().take(MAX_PILE_LOGS).enumerate() {
        let mut ring = 'R';
        if log.is_waiting {
            ring = 'A';
        } else if log.is_busy {
            // A busy session's ring pulses; each log is a step apart so they don't blink together.
            if (input.tick + i as u64) % 4 < 2 {
                ring = 'G';
            } else {
                ring = 'g';
            }
        }
        let top = bottom - 3 * (i as i32 + 1);
        let left = PILE_LEFT + (i as i32 % 2);
        for (y, line) in LOG.iter().enumerate() {
            for (x, key) in line.chars().enumerate() {
                let pixel = match key {
                    'e' => 'o',
                    'r' => ring,
                    other => other,
                };
                set_pixel(canvas, left + x as i32, top + y as i32, pixel);
            }
        }
    }
}

/// The dance replaces the hearts, but not chewing or sleeping: those say more about the sessions.
fn is_dancing(input: &FrameInput) -> bool {
    input.reaction == Reaction::Dance && is_free(input)
}

/// Laughing, like dancing, gives way to chewing, sleeping and being worn out.
fn is_laughing(input: &FrameInput) -> bool {
    input.reaction == Reaction::Laugh && is_free(input)
}

/// Not busy with anything that says more about the sessions than a dance or a laugh.
fn is_free(input: &FrameInput) -> bool {
    !input.is_working && !input.is_sleeping && !input.is_exhausted && !input.is_waiting
}

pub fn pixel_frame(input: &FrameInput) -> Canvas {
    // Waiting beats chewing and sleeping (but not being worn out), so draw it as if
    // the beaver did neither.
    let mut is_working = input.is_working;
    let mut is_sleeping = input.is_sleeping;
    let mut is_waiting = input.is_waiting;
    if input.is_exhausted {
        is_waiting = false;
    }
    if is_waiting {
        is_working = false;
        is_sleeping = false;
    }
    let input = &FrameInput {
        tick: input.tick,
        reaction: input.reaction,
        reaction_age: input.reaction_age,
        is_sleeping,
        is_exhausted: input.is_exhausted,
        is_working,
        is_waiting,
        logs: input.logs,
    };

    let mut canvas = new_canvas();
    // A slow sway: shift the whole beaver one pixel back and forth while awake.
    let mut sway = 0;
    let is_still = input.is_sleeping || input.is_exhausted || input.is_waiting;
    if !is_still && (input.tick / 6) % 2 == 1 {
        sway = 1;
    }
    let mut top = 6;
    if input.is_exhausted {
        // Slumped one pixel lower.
        top = 7;
    }
    if is_dancing(input) {
        // Dancing: hop on every other step and lean on every second hop.
        sway = ((input.tick / 2) % 2) as i32;
        top = 6 - (input.tick % 2) as i32;
    }
    if is_laughing(input) {
        // Shaking with laughter: a quick bounce on every step, no sway.
        sway = 0;
        top = 6 - (input.tick % 2) as i32;
    }
    let left = 1 + sway;
    draw_woodpile(&mut canvas, input);
    draw_beaver(&mut canvas, input, left, top);
    draw_effects(&mut canvas, input, left, top);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(logs: &[PileLog]) -> FrameInput<'_> {
        FrameInput {
            tick: 1,
            reaction: Reaction::None,
            reaction_age: 0,
            is_sleeping: false,
            is_exhausted: false,
            is_working: false,
            is_waiting: false,
            logs,
        }
    }

    /// Prints the canvas as palette keys: `PILE_LOGS=5 cargo test pile_preview -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pile_preview() {
        let count: usize = std::env::var("PILE_LOGS").ok().and_then(|n| n.parse().ok()).unwrap_or(4);
        let mut logs = Vec::new();
        for i in 0..count {
            logs.push(PileLog { is_busy: i == 1, is_waiting: i == 2 });
        }
        let mut frame_input = input(&logs);
        frame_input.tick = 0;
        if std::env::var("EXHAUSTED").is_ok() {
            frame_input.is_exhausted = true;
        }
        if std::env::var("WAITING").is_ok() {
            frame_input.is_waiting = true;
        }
        if std::env::var("LAUGH").is_ok() {
            frame_input.reaction = Reaction::Laugh;
            frame_input.reaction_age = 2;
        }
        if std::env::var("DANCE").is_ok() {
            frame_input.reaction = Reaction::Dance;
            frame_input.tick = 1;
            frame_input.reaction_age = 2;
        }
        let canvas = pixel_frame(&frame_input);
        for row in &canvas {
            let mut line = String::new();
            for pixel in row {
                line.push(pixel.unwrap_or('.'));
            }
            println!("{line}");
        }
    }

    #[test]
    fn frame_has_the_right_size() {
        let canvas = pixel_frame(&input(&[]));
        assert_eq!(canvas.len(), PIXEL_HEIGHT);
        assert!(canvas.iter().all(|row| row.len() == PIXEL_WIDTH));
    }

    #[test]
    fn beaver_is_symmetric_without_tail_and_pile() {
        let canvas = pixel_frame(&input(&[]));
        // The head (rows 6 to 17) has no tail beside it, so it mirrors around x = 1 + 9.5.
        for row in &canvas[6..18] {
            for x in 1..11 {
                let mirror = 1 + 19 - (x - 1);
                let left = row[x].map(|key| key != 'W' && key != 'E');
                let right = row[mirror].map(|key| key != 'W' && key != 'E');
                assert_eq!(left, right);
            }
        }
    }

    #[test]
    fn dancing_shows_notes_and_moves_the_beaver() {
        let mut frame_input = input(&[]);
        let still = pixel_frame(&frame_input);
        frame_input.reaction = Reaction::Dance;
        let dancing = pixel_frame(&frame_input);
        assert_ne!(still, dancing);
        let has_note = dancing.iter().flatten().any(|pixel| *pixel == Some('Q'));
        assert!(has_note);
        for key in dancing.iter().flatten().flatten() {
            assert!(color_of(*key).is_some(), "no color for {key}");
        }
    }

    #[test]
    fn laughing_shows_ha_and_closes_the_eyes() {
        let mut frame_input = input(&[]);
        frame_input.reaction = Reaction::Laugh;
        frame_input.reaction_age = 2;
        let canvas = pixel_frame(&frame_input);
        let pixels: Vec<char> = canvas.iter().flatten().flatten().copied().collect();
        assert!(pixels.contains(&'J'), "no HA");
        assert!(!pixels.contains(&'E'), "eyes still open");
        for key in &pixels {
            assert!(color_of(*key).is_some(), "no color for {key}");
        }

        frame_input.is_working = true;
        let canvas = pixel_frame(&frame_input);
        assert!(!canvas.iter().flatten().any(|pixel| *pixel == Some('J')), "laughs while chewing");
    }

    #[test]
    fn waiting_shows_a_question_mark_and_beats_chewing_and_sleeping() {
        let logs = [PileLog { is_busy: true, is_waiting: false }, PileLog { is_busy: false, is_waiting: true }];
        let mut frame_input = input(&logs);
        frame_input.is_waiting = true;
        frame_input.is_working = true;
        frame_input.is_sleeping = true;
        frame_input.reaction = Reaction::Dance;
        let canvas = pixel_frame(&frame_input);
        let pixels: Vec<char> = canvas.iter().flatten().flatten().copied().collect();
        assert!(pixels.contains(&'A'), "no question mark");
        assert!(!pixels.contains(&'C'), "still chewing");
        assert!(!pixels.contains(&'Z'), "still asleep");
        assert!(!pixels.contains(&'Q'), "still dancing");
        assert!(pixels.contains(&'E'), "eyes closed");
        for key in &pixels {
            assert!(color_of(*key).is_some(), "no color for {key}");
        }

        // Worn out beats waiting.
        frame_input.is_exhausted = true;
        let canvas = pixel_frame(&frame_input);
        let question_marks = canvas[..12].iter().flatten().filter(|pixel| **pixel == Some('A')).count();
        assert_eq!(question_marks, 0, "question mark while worn out");
    }

    #[test]
    fn exhausted_beats_dancing_and_chewing() {
        let mut frame_input = input(&[]);
        frame_input.reaction = Reaction::Dance;
        frame_input.is_working = true;
        frame_input.is_exhausted = true;
        let canvas = pixel_frame(&frame_input);
        let pixels: Vec<char> = canvas.iter().flatten().flatten().copied().collect();
        assert!(pixels.contains(&'S'), "no sweat drop");
        assert!(!pixels.contains(&'Q'), "still dancing");
        assert!(!pixels.contains(&'C'), "still chewing");
        // Slumped: the ears start one row lower than at rest (row 6).
        assert!(canvas[6].iter().all(|pixel| pixel.is_none() || *pixel == Some('S')));
        for key in &pixels {
            assert!(color_of(*key).is_some(), "no color for {key}");
        }
    }

    #[test]
    fn every_key_has_a_color() {
        let logs = [PileLog { is_busy: true, is_waiting: false }, PileLog { is_busy: false, is_waiting: false }];
        let mut frame_input = input(&logs);
        frame_input.is_working = true;
        let canvas = pixel_frame(&frame_input);
        for row in &canvas {
            for key in row.iter().flatten() {
                assert!(color_of(*key).is_some(), "no color for {key}");
            }
        }
    }
}
