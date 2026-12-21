//! Stack-buffered MPEG-TS packet emission example using `mpegts-kit` without allocation.

use mpegts_kit::{
    ContinuityCounter, Packet, PacketHeader, PatEntry, Pcr, PesHeader, Pid, PmtStream,
    StartAdaptation, StreamId, StreamType, TS_PACKET_SIZE, Timestamp, write_null_packet, write_pat,
    write_pcr, write_pes_continuation, write_pes_start, write_pmt,
};

fn main() {
    let video_pid = Pid::new(0x0100).unwrap();
    let audio_pid = Pid::new(0x0101).unwrap();
    let pmt_pid = Pid::new(0x1000).unwrap();

    let mut pkt = [0u8; TS_PACKET_SIZE];
    write_null_packet(&mut pkt);
    assert!(Packet::parse(&pkt).is_ok());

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
    assert!(Packet::parse(&pkt).is_ok());

    let opus_desc = [0x05, 4, b'O', b'p', b'u', b's'];
    write_pmt(
        &mut pkt,
        PacketHeader::new(pmt_pid),
        1,
        0,
        Some(video_pid),
        &[
            PmtStream::new(StreamType::H264, video_pid, &[]),
            PmtStream::new(StreamType::Opus, audio_pid, &opus_desc),
        ],
    )
    .unwrap();
    assert!(Packet::parse(&pkt).is_ok());

    let mut vhdr = PacketHeader::new(video_pid);
    vhdr.continuity_counter = ContinuityCounter::new();
    write_pcr(&mut pkt, vhdr, false, true, Pcr::from_90khz(90_000)).unwrap();
    assert_eq!(pkt[10] & 0x7e, 0x7e);

    let pes = PesHeader {
        stream_id: StreamId::VIDEO_MAIN,
        priority: false,
        data_alignment_indicator: true,
        copyright: false,
        original_or_copy: true,
        pts: Timestamp::new(90_000),
        dts: Timestamp::new(87_000),
        escr: None,
        header_data_length: 0,
    };
    write_pes_start(
        &mut pkt,
        vhdr,
        Some(StartAdaptation {
            discontinuity: false,
            random_access: true,
            pcr: None,
        }),
        &pes,
        0,
        &[0x00, 0x00, 0x00, 0x01, 0x65],
    )
    .unwrap();
    assert!(Packet::parse(&pkt).is_ok());

    vhdr.continuity_counter = vhdr.continuity_counter.next();
    write_pes_continuation(&mut pkt, vhdr, &[0xaa; 184]).unwrap();
    assert!(Packet::parse(&pkt).is_ok());
}
