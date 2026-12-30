use roland_piano::{
    Error,
    fp10::{self, Fp10, Meter, NoteUnit, RunningAction, Sound, Tempo, Update, Volume},
    protocol::{Address, Data, Identity, Message},
};

fn fixture(name: &str) -> Vec<u8> {
    include_str!("fixtures/fp10-usb.txt")
        .lines()
        .find_map(|line| {
            let (tag, hex) = line.split_once(' ')?;
            (tag == name).then(|| {
                hex.split_whitespace()
                    .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                    .collect()
            })
        })
        .unwrap_or_else(|| panic!("missing fixture {name}"))
}

fn instrument() -> Fp10 {
    let identity = Identity::decode(&fixture("identity")).unwrap();
    Fp10::identify(identity, &fixture("setup")).unwrap()
}

#[test]
fn identifies_by_setup_and_family() {
    let identity = Identity::decode(&fixture("identity")).unwrap();
    assert_eq!(identity.revision, [0x30, 1, 0, 0]);
    assert_eq!(instrument().codec().device_id(), 0x10);
    let other = Identity {
        family: [0x42, 0],
        ..identity
    };
    assert!(matches!(
        Fp10::identify(other, &fixture("setup")),
        Err(Error::UnsupportedInstrument)
    ));
    let incorrect_register = fixture("playback");
    assert!(matches!(
        Fp10::identify(identity, &incorrect_register),
        Err(Error::UnsupportedInstrument)
    ));
    let mut incorrect_setup = fixture("setup");
    incorrect_setup[12] = b'D';
    let checksum = incorrect_setup.len() - 2;
    incorrect_setup[checksum] = roland_piano::protocol::checksum(&incorrect_setup[8..checksum]);
    assert!(matches!(
        Fp10::identify(identity, &incorrect_setup),
        Err(Error::UnsupportedInstrument)
    ));
}

#[test]
fn reads_real_snapshots_and_correlates() {
    let codec = instrument().codec();
    let playback = fixture("playback");
    let settings = fixture("settings");
    let Message::Data(a) = codec.decode(&playback).unwrap() else {
        panic!()
    };
    let Message::Data(b) = codec.decode(&settings).unwrap() else {
        panic!()
    };
    assert_eq!(fp10::read_playback().response(b), Ok(None));
    assert_eq!(fp10::read_running().response(a), Ok(None));
    let state = fp10::read_playback().response(a).unwrap().unwrap();
    assert_eq!(state.meter.signature(), (12, 8));
    assert_eq!(state.bpm, 44);
    assert_eq!(state.unit, NoteUnit::DottedQuarter);
    assert!(!state.running);
    let settings = fp10::read_settings().response(b).unwrap().unwrap();
    assert_eq!(settings.meter, state.meter);
    assert_eq!(settings.volume.level(), 6);
    assert!(settings.accent);
    let update = Update::decode(a).unwrap();
    assert_eq!(update.meter, Some(state.meter));
    assert_eq!(update.bpm, Some(44));
    assert_eq!(update.running, Some(false));
    assert_eq!(update.volume, None);
    let update = Update::decode(b).unwrap();
    assert_eq!(update.accent, Some(true));
    assert_eq!(update.volume, Some(settings.volume));
}

#[test]
fn unknown_parameters_and_invalid_values() {
    let address = Address::new([1, 0, 2, 0x21]).unwrap();
    let invalid = Data::new(address, &[11]).unwrap();
    assert_eq!(Update::decode(invalid), Err(Error::UnexpectedValue));
    let codec = instrument().codec();
    let unknown = fixture("map_version");
    let Message::Data(data) = codec.decode(&unknown).unwrap() else {
        panic!()
    };
    assert_eq!(Update::decode(data), Ok(Update::default()));
    assert_eq!(Tempo::new(9), Err(Error::OutOfRange));
    assert_eq!(Tempo::new(501), Err(Error::OutOfRange));
    assert!(Tempo::new(10).is_ok());
    assert!(Tempo::new(500).is_ok());
    assert_eq!(Volume::new(0), Err(Error::OutOfRange));
    assert_eq!(Volume::new(11), Err(Error::OutOfRange));
    assert!(Volume::new(1).is_ok());
    assert!(Volume::new(10).is_ok());
    assert_eq!(Meter::new(0, 4), Err(Error::OutOfRange));
    assert_eq!(Meter::new(4, 8), Err(Error::OutOfRange));
    assert!(matches!(Sound::new(2), Err(Error::UnsupportedCapability)));
}

#[test]
fn running_operations_only_toggle_on_state_transition_and_require_verification() {
    let codec = instrument().codec();
    for (action, before, after) in [
        (RunningAction::Start, true, true),
        (RunningAction::Start, false, true),
        (RunningAction::Stop, false, false),
        (RunningAction::Stop, true, false),
        (RunningAction::Toggle, true, false),
        (RunningAction::Toggle, false, true),
    ] {
        let change = action.plan(before);
        assert_eq!(change.command().is_some(), before != after);
        if let Some(command) = change.command() {
            let mut packet = [0; 32];
            assert_eq!(
                codec.encode(command.message(), &mut packet).unwrap(),
                [
                    0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 5, 9, 0, 0x71, 0xf7
                ]
            );
        }
        assert_eq!(change.verify(after), Ok(()));
        assert_eq!(change.verify(!after), Err(Error::ReadbackMismatch));
    }
}

#[test]
fn decodes_panel_notifications_and_combined_software_update() {
    let codec = instrument().codec();
    let decode = |name| {
        let packet = fixture(name);
        let Message::Data(data) = codec.decode(&packet).unwrap() else {
            panic!()
        };
        Update::decode(data).unwrap()
    };
    assert_eq!(
        decode("panel_start"),
        Update {
            running: Some(true),
            ..Update::default()
        }
    );
    assert_eq!(
        decode("panel_stop"),
        Update {
            running: Some(false),
            ..Update::default()
        }
    );
    assert_eq!(
        decode("panel_tempo_up"),
        Update {
            bpm: Some(45),
            ..Update::default()
        }
    );
    assert_eq!(
        decode("panel_tempo_down"),
        Update {
            bpm: Some(44),
            ..Update::default()
        }
    );
    assert_eq!(
        decode("software_meter"),
        Update {
            unit: Some(NoteUnit::Quarter),
            bpm: Some(67),
            meter: Some(Meter::new(4, 4).unwrap()),
            ..Update::default()
        }
    );
    assert_eq!(decode("accent_on").accent, Some(true));
    assert_eq!(decode("sound_one").sound, Some(Sound::new(1).unwrap()));
    let sound = fixture("sound_one");
    let Message::Data(data) = codec.decode(&sound).unwrap() else {
        panic!()
    };
    assert_eq!(
        fp10::read_sound().response(data),
        Ok(Some(Sound::new(1).unwrap()))
    );
}
