//! Portable wire-level tests executed natively and under WebAssembly.
use mpegts_kit::crc::crc32_mpeg2;
use mpegts_kit::pes::PesHeader;
use mpegts_kit::psi::{StreamType, parse_pat_payload, parse_pmt_payload};
use mpegts_kit::{
    ClockUnwrapper, ContinuityCounter, Packet, PacketHeader, ParseError, PatEntry, Pcr, Pid,
    PmtStream, ScramblingControl, StartAdaptation, StreamId, TS_PACKET_SIZE, Timestamp, WriteError,
    signed_delta, write_null_packet, write_pat, write_pcr, write_pes_continuation, write_pes_start,
    write_pmt,
};

#[cfg_attr(test, test)]
fn crc_matches_iso_13818_1_pat() {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    let pmt_pid = Pid::new(0x1000).unwrap();
    write_pat(
        &mut pkt,
        PacketHeader::new(Pid::PAT),
        1,
        3,
        &[PatEntry {
            program_number: 1,
            pid: pmt_pid,
        }],
    )
    .unwrap();
    assert_eq!(crc32_mpeg2(&pkt[5..21]), 0);
    let parsed = Packet::parse(&pkt).unwrap();
    let pat = parse_pat_payload(parsed.payload.unwrap(), true).unwrap();
    assert_eq!(pat.transport_stream_id, 1);
    assert_eq!(pat.version_number, 3);
    assert!(pat.current_next);
    let mut entries = pat.entries();
    assert_eq!(
        entries.next(),
        Some(PatEntry {
            program_number: 1,
            pid: pmt_pid,
        })
    );
    assert_eq!(entries.next(), None);
}

#[cfg_attr(test, test)]
fn pmt_round_trips_multi_codec_descriptors() {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    let pmt_pid = Pid::new(0x1000).unwrap();
    let hevc_pid = Pid::new(0x0100).unwrap();
    let opus_pid = Pid::new(0x0101).unwrap();
    let av1_pid = Pid::new(0x0102).unwrap();
    let aac_pid = Pid::new(0x0103).unwrap();
    let opus_desc = [0x05, 4, b'O', b'p', b'u', b's'];
    let av1_desc = [0x05, 4, b'A', b'V', b'0', b'1'];
    let streams = [
        PmtStream::new(StreamType::Hevc, hevc_pid, &[]),
        PmtStream::new(StreamType::Opus, opus_pid, &opus_desc),
        PmtStream::new(StreamType::Av1, av1_pid, &av1_desc),
        PmtStream::new(StreamType::AdtsAac, aac_pid, &[]),
    ];
    write_pmt(
        &mut pkt,
        PacketHeader::new(pmt_pid),
        1,
        5,
        Some(hevc_pid),
        &streams,
    )
    .unwrap();
    let parsed = Packet::parse(&pkt).unwrap();
    let pmt = parse_pmt_payload(parsed.payload.unwrap(), true).unwrap();
    assert_eq!(pmt.program_number, 1);
    assert_eq!(pmt.version_number, 5);
    assert_eq!(pmt.pcr_pid, Some(hevc_pid));
    let mut it = pmt.streams();
    let s0 = it.next().unwrap();
    assert_eq!((s0.stream_type, s0.pid), (StreamType::Hevc, hevc_pid));
    let s1 = it.next().unwrap();
    assert_eq!((s1.stream_type, s1.pid), (StreamType::Opus, opus_pid));
    let s2 = it.next().unwrap();
    assert_eq!((s2.stream_type, s2.pid), (StreamType::Av1, av1_pid));
    let s3 = it.next().unwrap();
    assert_eq!((s3.stream_type, s3.pid), (StreamType::AdtsAac, aac_pid));
    assert_eq!(it.next(), None);
}

#[cfg_attr(test, test)]
fn pcr_reserved_bits_and_33_bit_wrap_are_exact() {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    let pcr = Pcr::new(Timestamp::MAX, 299).unwrap();
    write_pcr(
        &mut pkt,
        PacketHeader::new(Pid::new(256).unwrap()),
        true,
        true,
        pcr,
    )
    .unwrap();
    assert_eq!(pkt[4], 183);
    assert_eq!(pkt[5], 0xd0);
    assert_eq!(pkt[10] & 0x7e, 0x7e);

    let parsed = Packet::parse(&pkt).unwrap();
    let af = parsed.adaptation.unwrap();
    assert!(af.discontinuity_indicator);
    assert!(af.random_access_indicator);
    assert_eq!(af.pcr, Some(pcr));
    assert!(parsed.payload.is_none());

    let mut unwrap = ClockUnwrapper::new();
    let before = unwrap.unwrap(Timestamp::MAX - 900);
    let after = unwrap.unwrap(900);
    assert_eq!(after - before, 1801);
    assert_eq!(signed_delta(900, Timestamp::MAX - 900), 1801);
    assert_eq!(signed_delta(Timestamp::MAX - 900, 900), -1801);
}

#[cfg_attr(test, test)]
fn pes_start_stuffing_and_continuations_round_trip() {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    let pid = Pid::new(256).unwrap();
    let mut hdr = PacketHeader::new(pid);
    hdr.scrambling = ScramblingControl::NotScrambled;
    hdr.continuity_counter = ContinuityCounter::from_u8(7).unwrap();

    let pes = PesHeader {
        stream_id: StreamId::VIDEO_MAIN,
        priority: false,
        data_alignment_indicator: true,
        copyright: false,
        original_or_copy: true,
        pts: Timestamp::new(90_000),
        dts: Timestamp::new(87_000),
        escr: None,
        header_data_length: 11, // 10 bytes PTS+DTS + 1 stuffing byte
    };
    assert_eq!(pes.encoded_len(), 20);
    write_pes_start(
        &mut pkt,
        hdr,
        Some(StartAdaptation {
            discontinuity: true,
            random_access: true,
            pcr: None,
        }),
        &pes,
        30,
        &[1, 2, 3, 4],
    )
    .unwrap();
    let parsed = Packet::parse(&pkt).unwrap();
    assert!(parsed.header.payload_unit_start_indicator);
    let af = parsed.adaptation.unwrap();
    assert!(af.discontinuity_indicator);
    assert!(af.random_access_indicator);
    let started = PesHeader::parse(parsed.payload.unwrap()).unwrap();
    assert_eq!(started.header.pts, Timestamp::new(90_000));
    assert_eq!(started.header.dts, Timestamp::new(87_000));
    assert_eq!(started.expected_payload, Some(16));
    assert_eq!(started.payload, &[1, 2, 3, 4]);

    // Check 182, 183, 184 continuation boundaries plus error bounds.
    for len in [1usize, 182, 183, 184] {
        let mut c = [0u8; TS_PACKET_SIZE];
        let payload = [0x5a; 184];
        write_pes_continuation(&mut c, hdr, &payload[..len]).unwrap();
        let cp = Packet::parse(&c).unwrap();
        assert_eq!(cp.payload.unwrap(), &payload[..len]);
        if len == 183 {
            assert_eq!(c[3] & 0x30, 0x30);
            assert_eq!(c[4], 0);
        }
    }
    let mut bad = [0u8; TS_PACKET_SIZE];
    assert_eq!(
        write_pes_continuation(&mut bad, hdr, &[]),
        Err(WriteError::InvalidPayloadLength)
    );
    bad[0] = 0x00;
    assert_eq!(Packet::parse(&bad), Err(ParseError::InvalidSyncByte));

    write_null_packet(&mut bad);
    assert_eq!(Packet::parse(&bad).unwrap().header.pid, Pid::NULL);
}

#[cfg(not(test))]
fn main() -> std::process::ExitCode {
    let checks: &[fn()] = &[
        crc_matches_iso_13818_1_pat,
        pmt_round_trips_multi_codec_descriptors,
        pcr_reserved_bits_and_33_bit_wrap_are_exact,
        pes_start_stuffing_and_continuations_round_trip,
    ];
    for check in checks {
        check();
    }
    std::process::ExitCode::from(u8::try_from(checks.len()).unwrap())
}
