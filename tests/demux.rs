//! Push demuxer tests covering sync recovery, bounds enforcement, and multi-packet PSI.
#![cfg(feature = "alloc")]

use mpegts_kit::{
    DemuxConfig, DemuxError, DemuxEvent, Demuxer, PacketHeader, PatEntry, PesHeader, Pid,
    PmtStream, StreamId, StreamType, TS_PACKET_SIZE, Timestamp, write_null_packet, write_pat,
    write_pes_continuation, write_pes_start, write_pmt,
};

fn build_tables(pid: Pid, stream_type: StreamType) -> Vec<u8> {
    let mut wire = Vec::with_capacity(TS_PACKET_SIZE * 2);
    let mut pkt = [0u8; TS_PACKET_SIZE];
    let pmt_pid = Pid::new(0x1000).unwrap();
    write_pat(
        &mut pkt,
        PacketHeader::new(Pid::PAT),
        1,
        0,
        &[PatEntry {
            program_number: 1,
            pid: pmt_pid,
        }],
    )
    .unwrap();
    wire.extend_from_slice(&pkt);
    let desc: &[u8] = match stream_type {
        StreamType::Opus => &[0x05, 4, b'O', b'p', b'u', b's'],
        StreamType::Av1 => &[0x05, 4, b'A', b'V', b'0', b'1'],
        _ => &[],
    };
    write_pmt(
        &mut pkt,
        PacketHeader::new(pmt_pid),
        1,
        0,
        Some(pid),
        &[PmtStream::new(stream_type, pid, desc)],
    )
    .unwrap();
    wire.extend_from_slice(&pkt);
    wire
}

fn pes_start_pkt(pid: Pid, cc: u8, stream_id: u8, declared_len: u16, payload: &[u8]) -> [u8; 188] {
    let mut hdr = PacketHeader::new(pid);
    hdr.continuity_counter = mpegts_kit::ContinuityCounter::from_u8(cc & 0x0f).unwrap();
    let pes = PesHeader {
        stream_id: StreamId::new(stream_id),
        priority: false,
        data_alignment_indicator: true,
        copyright: false,
        original_or_copy: true,
        pts: Timestamp::new(90_000),
        dts: None,
        escr: None,
        header_data_length: 0,
    };
    let mut pkt = [0u8; TS_PACKET_SIZE];
    write_pes_start(&mut pkt, hdr, None, &pes, declared_len, payload).unwrap();
    pkt
}

fn pes_cont_pkt(pid: Pid, cc: u8, payload: &[u8]) -> [u8; 188] {
    let mut hdr = PacketHeader::new(pid);
    hdr.continuity_counter = mpegts_kit::ContinuityCounter::from_u8(cc & 0x0f).unwrap();
    let mut pkt = [0u8; TS_PACKET_SIZE];
    write_pes_continuation(&mut pkt, hdr, payload).unwrap();
    pkt
}

#[test]
fn sync_loss_duplicate_and_gap_recovery() {
    let pid = Pid::new(256).unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(b"\x01\x02\x03");
    wire.extend_from_slice(&build_tables(pid, StreamType::AdtsAac));
    let mut null = [0u8; 188];
    write_null_packet(&mut null);
    wire.extend_from_slice(&null);

    let p1 = pes_start_pkt(pid, 0, 0xc0, 12, &[1, 2, 3, 4]);
    wire.extend_from_slice(&p1);
    wire.extend_from_slice(&p1); // Exact duplicate retransmission is silently skipped.
    // CC jump from 0 to 2 resets open unbounded/pending state and emits new packet cleanly.
    let p2 = pes_start_pkt(pid, 2, 0xc0, 12, &[5, 6, 7, 8]);
    wire.extend_from_slice(&p2);

    let mut demux = Demuxer::with_defaults();
    let mut resets = 0usize;
    let mut payloads = Vec::new();
    for chunk in wire.chunks(17) {
        demux
            .push(chunk, |ev| -> Result<(), ()> {
                match ev {
                    DemuxEvent::Reset { .. } => resets += 1,
                    DemuxEvent::Pes(pes) => payloads.push(pes.data.to_vec()),
                    DemuxEvent::Program(_) | DemuxEvent::PacketDropped => {}
                }
                Ok(())
            })
            .unwrap();
    }
    let report = demux.finish(false, |_| Ok::<(), ()>(())).unwrap();
    assert_eq!(report, mpegts_kit::FinishReport::default());
    assert_eq!(resets, 2); // Leading garbage + CC gap.
    assert_eq!(demux.dropped_packets(), 2);
    assert_eq!(payloads, vec![vec![1, 2, 3, 4], vec![5, 6, 7, 8]]);
}

#[test]
fn pes_limits_enforce_single_and_aggregate_caps_atomically() {
    let pid = Pid::new(256).unwrap();
    let mut demux = Demuxer::new(DemuxConfig {
        max_input_bytes: 1024 * 1024,
        max_pes_bytes: 300,
        max_pending_pes_bytes: 400,
        max_reusable_pes_capacity: 512,
        ..DemuxConfig::default()
    });
    demux
        .push(&build_tables(pid, StreamType::H264), |_| Ok::<(), ()>(()))
        .unwrap();
    demux
        .push(&pes_start_pkt(pid, 0, 0xe0, 0, &[0xaa; 170]), |_| {
            Ok::<(), ()>(())
        })
        .unwrap();
    assert_eq!(demux.pending_bytes(), 170);
    // Transiently adding a 250-byte start would exceed 400 bytes aggregate limit.
    let err = demux
        .push(&pes_start_pkt(pid, 1, 0xe0, 258, &[0xbb; 10]), |_| {
            Ok::<(), ()>(())
        })
        .unwrap_err();
    assert_eq!(err, DemuxError::LimitExceeded);
    assert!(demux.is_failed());
    assert_eq!(demux.pending_bytes(), 0);
}

#[test]
fn clean_close_trims_only_incomplete_audio_tail() {
    let pid = Pid::new(257).unwrap();
    let mut wire = build_tables(pid, StreamType::AdtsAac);
    wire.extend_from_slice(&pes_start_pkt(pid, 0, 0xc0, 20, &[1, 2, 3, 4]));

    let mut strict = Demuxer::with_defaults();
    strict.push(&wire, |_| Ok::<(), ()>(())).unwrap();
    let strict_rep = strict.finish(false, |_| Ok::<(), ()>(())).unwrap();
    assert!(strict_rep.truncated_bounded_pes);
    assert!(!strict_rep.trimmed_audio_tail);
    assert_eq!(strict.dropped_packets(), 1);

    let mut clean = Demuxer::with_defaults();
    clean.push(&wire, |_| Ok::<(), ()>(())).unwrap();
    let clean_rep = clean.finish(true, |_| Ok::<(), ()>(())).unwrap();
    assert!(!clean_rep.truncated_bounded_pes);
    assert!(clean_rep.trimmed_audio_tail);
    assert_eq!(clean.dropped_packets(), 0);

    // Bounded completion spanning two packets still delivers cleanly.
    let mut wire2 = build_tables(pid, StreamType::AdtsAac);
    wire2.extend_from_slice(&pes_start_pkt(pid, 0, 0xc0, 20, &[1, 2, 3, 4, 5, 6]));
    wire2.extend_from_slice(&pes_cont_pkt(pid, 1, &[7, 8, 9, 10, 11, 12]));
    let mut out = Vec::new();
    let mut ok = Demuxer::with_defaults();
    ok.push(&wire2, |ev| -> Result<(), ()> {
        if let DemuxEvent::Pes(p) = ev {
            out.push(p.data.to_vec());
        }
        Ok(())
    })
    .unwrap();
    let rep = ok.finish(false, |_| Ok::<(), ()>(())).unwrap();
    assert!(!rep.truncated_bounded_pes);
    assert_eq!(out, vec![vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]]);
}

#[test]
fn multi_packet_psi_reassembly_works() {
    let pmt_pid = Pid::new(0x1000).unwrap();
    let mut demux = Demuxer::with_defaults();
    let mut pat = [0u8; 188];
    write_pat(
        &mut pat,
        PacketHeader::new(Pid::PAT),
        1,
        0,
        &[PatEntry {
            program_number: 1,
            pid: pmt_pid,
        }],
    )
    .unwrap();
    demux.push(&pat, |_| Ok::<(), ()>(())).unwrap();

    // Build a valid PMT with 36 streams (>184 bytes) so it spans two TS packets.
    let mut section = vec![
        0x02, 0xb0, 0x00, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x00, 0xf0, 0x00,
    ];
    for i in 0..36u16 {
        let pid = 0x0100 + i;
        section.extend_from_slice(&[0x1b, 0xe0 | ((pid >> 8) as u8), pid as u8, 0xf0, 0x00]);
    }
    let slen = (section.len() - 3 + 4) as u16;
    section[1] = 0xb0 | ((slen >> 8) as u8 & 0x0f);
    section[2] = slen as u8;
    let crc = mpegts_kit::crc::crc32_mpeg2(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    assert!(section.len() > 183);

    let mut pkt1 = [0xffu8; 188];
    pkt1[..5].copy_from_slice(&[0x47, 0x50, 0x00, 0x10, 0x00]);
    pkt1[5..].copy_from_slice(&section[..183]);

    let mut pkt2 = [0xffu8; 188];
    pkt2[..4].copy_from_slice(&[0x47, 0x10, 0x00, 0x11]);
    let rem = &section[183..];
    pkt2[4..4 + rem.len()].copy_from_slice(rem);

    let mut seen_streams = 0usize;
    demux
        .push(&[pkt1, pkt2].concat(), |ev| -> Result<(), ()> {
            if let DemuxEvent::Program(prog) = ev {
                seen_streams = prog.streams.len();
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(seen_streams, 36);
}

#[test]
fn push_pes_helpers_match_stack_writers_and_leave_vec_untouched_on_error() {
    use mpegts_kit::{Pcr, StartAdaptation, WriteError, push_pes_continuation, push_pes_start};

    let pid = Pid::new(0x0100).unwrap();
    let hdr = PacketHeader::new(pid);

    for len in [1usize, 2, 3, 183, 184] {
        let payload: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(7)).collect();
        let mut stack = [0u8; TS_PACKET_SIZE];
        write_pes_continuation(&mut stack, hdr, &payload).unwrap();
        let mut vec_out = vec![0xaa, 0xbb];
        push_pes_continuation(&mut vec_out, hdr, &payload).unwrap();
        assert_eq!(&vec_out[2..], &stack);
    }

    let mut untouched = vec![0x11, 0x22];
    assert_eq!(
        push_pes_continuation(&mut untouched, hdr, &[]),
        Err(WriteError::InvalidPayloadLength)
    );
    assert_eq!(untouched, vec![0x11, 0x22]);

    let adaptations = [
        None,
        Some(StartAdaptation {
            discontinuity: true,
            random_access: false,
            pcr: None,
        }),
        Some(StartAdaptation {
            discontinuity: false,
            random_access: true,
            pcr: Some(Pcr::from_90khz(180_000)),
        }),
    ];
    for adapt in adaptations {
        let min_adp = adapt.map_or(0, |a| if a.pcr.is_some() { 8 } else { 2 });
        let pes = PesHeader {
            stream_id: StreamId::new(0xe0),
            priority: false,
            data_alignment_indicator: true,
            copyright: false,
            original_or_copy: true,
            pts: Timestamp::new(90_000),
            dts: Timestamp::new(87_000),
            escr: None,
            header_data_length: 0,
        };
        let max_payload = 184 - pes.encoded_len() - min_adp;
        for len in [0usize, 1, max_payload.saturating_sub(1), max_payload] {
            let payload: Vec<u8> = (0..len).map(|i| i as u8 ^ 0x5a).collect();
            let mut stack = [0u8; TS_PACKET_SIZE];
            write_pes_start(&mut stack, hdr, adapt, &pes, 0, &payload).unwrap();
            let mut vec_out = vec![0x33];
            push_pes_start(&mut vec_out, hdr, adapt, &pes, 0, &payload).unwrap();
            assert_eq!(&vec_out[1..], &stack);
        }
    }

    let invalid_pes = PesHeader {
        stream_id: StreamId::new(0xe0),
        priority: false,
        data_alignment_indicator: true,
        copyright: false,
        original_or_copy: true,
        pts: None,
        dts: Timestamp::new(90_000),
        escr: None,
        header_data_length: 0,
    };
    assert_eq!(
        push_pes_start(&mut untouched, hdr, None, &invalid_pes, 0, &[1, 2, 3]),
        Err(WriteError::InvalidField)
    );
    assert_eq!(untouched, vec![0x11, 0x22]);
}

#[test]
fn deferred_bounded_pes_flushes_on_next_pusi_or_finish() {
    let pid = Pid::new(258).unwrap();
    let cfg = DemuxConfig {
        defer_bounded_pes_flush: true,
        ..DemuxConfig::default()
    };

    // Single-packet and multi-packet bounded PES stay buffered until next PUSI or finish.
    let mut demux = Demuxer::new(cfg);
    let mut out = Vec::new();
    demux
        .push(
            &build_tables(pid, StreamType::AdtsAac),
            |_| Ok::<(), ()>(()),
        )
        .unwrap();
    demux
        .push(
            &pes_start_pkt(pid, 0, 0xc0, 12, &[1, 2, 3, 4]),
            |ev| -> Result<(), ()> {
                if let DemuxEvent::Pes(p) = ev {
                    out.push(p.data.to_vec());
                }
                Ok(())
            },
        )
        .unwrap();
    assert!(out.is_empty());

    // Multi-packet bounded PES on same PID flushes the deferred single-packet PES at PUSI,
    // then flushes immediately when its own final continuation packet completes.
    let mut two_pkt = Vec::new();
    two_pkt.extend_from_slice(&pes_start_pkt(pid, 1, 0xc0, 20, &[5, 6, 7, 8, 9, 10]));
    two_pkt.extend_from_slice(&pes_cont_pkt(pid, 2, &[11, 12, 13, 14, 15, 16]));
    demux
        .push(&two_pkt, |ev| -> Result<(), ()> {
            if let DemuxEvent::Pes(p) = ev {
                out.push(p.data.to_vec());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        out,
        vec![
            vec![1, 2, 3, 4],
            vec![5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        ]
    );

    // Another single-packet bounded PES stays buffered until finish().
    demux
        .push(
            &pes_start_pkt(pid, 3, 0xc0, 10, &[17, 18]),
            |ev| -> Result<(), ()> {
                if let DemuxEvent::Pes(p) = ev {
                    out.push(p.data.to_vec());
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(out.len(), 2);

    let rep = demux
        .finish(true, |ev| -> Result<(), ()> {
            if let DemuxEvent::Pes(p) = ev {
                out.push(p.data.to_vec());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(rep, mpegts_kit::FinishReport::default());
    assert_eq!(
        out,
        vec![
            vec![1, 2, 3, 4],
            vec![5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            vec![17, 18],
        ]
    );

    // Sync loss discards a buffered complete deferred PES; clean close still trims only incomplete tails.
    let mut lost = Demuxer::new(cfg);
    let mut lost_out = Vec::new();
    lost.push(
        &build_tables(pid, StreamType::AdtsAac),
        |_| Ok::<(), ()>(()),
    )
    .unwrap();
    lost.push(&pes_start_pkt(pid, 0, 0xc0, 12, &[9, 9, 9, 9]), |_| {
        Ok::<(), ()>(())
    })
    .unwrap();
    lost.push(b"\x01\x02", |_| Ok::<(), ()>(())).unwrap();
    lost.finish(true, |ev| -> Result<(), ()> {
        if let DemuxEvent::Pes(p) = ev {
            lost_out.push(p.data.to_vec());
        }
        Ok(())
    })
    .unwrap();
    assert!(lost_out.is_empty());

    let mut incomplete = Demuxer::new(cfg);
    incomplete
        .push(
            &build_tables(pid, StreamType::AdtsAac),
            |_| Ok::<(), ()>(()),
        )
        .unwrap();
    incomplete
        .push(&pes_start_pkt(pid, 0, 0xc0, 20, &[1, 2, 3, 4]), |_| {
            Ok::<(), ()>(())
        })
        .unwrap();
    let trim_rep = incomplete.finish(true, |_| Ok::<(), ()>(())).unwrap();
    assert!(trim_rep.trimmed_audio_tail);
    assert!(!trim_rep.truncated_bounded_pes);
}
