# RDP graphics pipeline codecs and how they keep text/UI sharp

Scope: ClearCodec, Planar, AVC420, AVC444/AVC444v2, Alpha, Progressive RemoteFX, NSCodec, plus server-side codec selection. Primary sources: Microsoft Open Specifications (learn.microsoft.com), Microsoft RDS blog posts, FreeRDP and xrdp source (both Apache-2.0). Anything not read in the original is marked UNVERIFIED. Tool note: the WebFetch tool returns model-summarised text for non-spec pages (blog, FreeRDP source), so line-level source claims from FreeRDP/xrdp are second-hand summaries of the code; spec pages were returned verbatim.

## 1. ClearCodec (MS-RDPEGFX 2.2.4.1): layers, V-bar caches, glyph cache, why it suits text

### Takeaway
ClearCodec is a lossless, non-transform codec: a CLEARCODEC_COMPOSITE_PAYLOAD with three optional layers (residual RLE, bands of cached V-bars, subcodecs incl. NSCodec/RLEX) plus a whole-rectangle glyph cache. It exploits that text/UI has few colours and repeating vertical pixel columns and repeating glyph bitmaps. Microsoft published no ClearCodec-specific compression ratio; the only published text-codec figure is 500:1 vs 400:1 (RDP7) for a Knowledge Worker scenario, and it is not stated to be ClearCodec.

### Cited Findings
- Codec ID: ClearCodec is RDPGFX_CODECID_CLEARCODEC 0x0008 (spec sections 2.2.4.1, 3.3.8.1); Planar is 0x000A (refs MS-RDPEGDI 2.2.2.5.1 and 3.1.9); Alpha is 0x000C (section 2.2.4.3) — [MS-RDPEGFX codec ID listing via search](https://msdn.microsoft.com/en-us/library/hh537896.aspx)
- CLEARCODEC_COMPOSITE_PAYLOAD: three 4-byte counts (residualByteCount, bandsByteCount, subcodecByteCount), then optional residualData (first layer), bandsData (second layer), subcodecData (third layer); each is omitted when its count is zero — [MS-RDPEGFX CLEARCODEC_COMPOSITE_PAYLOAD](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/23253264-20f7-4a85-b6b4-023ca955cb3f)
- Residual layer (CLEARCODEC_RESIDUAL_DATA): pixels left-to-right, top-to-bottom, stored as a succession of CLEARCODEC_RGB_RUN_SEGMENT (BGR colour + run length); pixel count may be <= image pixels — [MS-RDPEGFX CLEARCODEC_RESIDUAL_DATA](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/4e42306a-ff66-426f-95c4-d53ae5dba900). FreeRDP: run length byte 0xFF means a UINT16 follows, and 0xFFFF means a UINT32 follows — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)
- Bands layer (CLEARCODEC_BAND): xStart/xEnd/yStart/yEnd (2 bytes each, inclusive end), background blueBkg/greenBkg/redBkg, then one CLEARCODEC_VBAR per x column (count = xEnd - xStart + 1, left to right); maximum band height is 52 pixels — [MS-RDPEGFX CLEARCODEC_BAND](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/e6f05a9f-0753-4fad-ab47-c01e2f316379)
- V-bar header types (FreeRDP): 0x8000 = VBAR_CACHE_HIT (index into full V-bar storage), 0x4000 = SHORT_VBAR_CACHE_HIT (index into short V-bar storage plus a 1-byte offset), 0x0000 = SHORT_VBAR_CACHE_MISS (yOn/yOff in header, followed by raw BGR pixels, then stored in the short cache). A column is rebuilt as background, short-cache pixels, background; heights above 52 are rejected. Cache sizes: V-bar storage 32768 entries, short V-bar storage 16384, glyph cache 4000 entries — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c); the 4000-glyph/16384/32768 numbers also appear in [IronRDP PR 1174 via search](https://gh.hhj520.top/Devolutions/IronRDP/pull/1174)
- Short-miss payload length is 3 x (shortVBarYOff - shortVBarYOn) bytes (RGB per pixel); IronRDP notes a fix that shortVBarYOff is an absolute end-row, not a pixel count — [MS-RDPEGFX CLEARCODEC_VBAR via search](https://docs.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/8faa4996-5d9a-4fd2-abe9-85a5073b899f); [IronRDP PR 1174](https://gh.hhj520.top/Devolutions/IronRDP/pull/1174)
- Glyph flags (FreeRDP): CLEARCODEC_FLAG_GLYPH_INDEX 0x01 (payload stored into a glyph cache slot), GLYPH_HIT 0x02 (draw from existing slot; HIT without INDEX is rejected), CACHE_RESET 0x04 (resets V-bar cursors; glyph cache not touched). Glyph capped at 1024x1024 — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)
- Subcodec layer (FreeRDP): 13-byte header per block (xStart, yStart, width, height, bitmapDataByteCount, subcodecId); ids 0 = raw BGR24, 1 = NSCodec, 2 = RLEX (palette of 1..127 entries, runs by palette-index suite plus run-length factor) — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)
- FreeRDP's ENCODER is minimal and shows one possible server policy: never uses the glyph cache (glyphFlags always 0); always computes a residual-RLE baseline; if more than 40% of pixels are unique colours (nPixels x 2/5) it tries NSCodec (colour-loss 3, no chroma subsampling) and uses it only if < 3 bytes/pixel and smaller than residual; otherwise, if residual exceeds the minimum band cost (11 bytes per band + 2 per column), it encodes bands with a hash lookup per column (hit = VBAR_CACHE_HIT, miss = raw write and insert) and commits without a size comparison — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)
- Microsoft says the Windows 8 text codec is "a high compression ratio and high quality"; example Knowledge Worker scenario: RDP7 400:1, RemoteFX text codec 500:1 — [RemoteFX Adaptive Graphics blog](https://techcommunity.microsoft.com/blog/microsoft-security-blog/remotefx-adaptive-graphics-in-windows-server-2012-and-windows-8/247454). The post does not name ClearCodec.

### Inferences
- Why it is good for text: columns of text strokes recur across glyphs and across redraws, so a per-column cache plus a per-rectangle glyph cache turns repeat text into a few index bytes. Everything is lossless, so there is no ringing or chroma bleed. This is the "exact repeat / dictionary" idea (cf. repo task #108 "Folio codec stage 0").
- The tiered split is a ready design: cheapest layer first (glyph hit), then column cache, then run-length for flat areas, then a transform subcodec only for photographic content.
- ClearCodec being "the Windows text codec" is plausible (it is the lossless codec in the GFX pipeline, and Microsoft says the text codec was new in Windows 8) but not confirmed in any source I read.

### Gaps
- Spec text for the glyph cache (CLEARCODEC_BITMAP_DATA / 2.2.4.1 top section, glyphIndex, flags semantics, 3.3.8.1 processing rules) was not read; glyph details above come from FreeRDP's summary only. UNVERIFIED against the spec.
- No published compression ratio or text-vs-image bandwidth for ClearCodec alone.
- How Windows decides glyph hit vs miss on the server (the Windows encoder is closed-source) is not documented.

## 2. Planar codec / RDP 6.0 bitmap compression (MS-RDPEGDI 2.2.2.5.1, 3.1.9) and NSCodec (MS-RDPNSC)

### Takeaway
Planar (RDP6_BITMAP_STREAM) is a plane-separated lossless/near-lossless bitmap codec: optional alpha plane, then three colour planes, each RLE-compressed, with optional AYCoCg conversion, colour-loss reduction and chroma subsampling. NSCodec is the same family in a separate spec (MS-RDPNSC), used for 32 bpp bitmaps. Both are CPU-cheap general-purpose codecs; neither has a progressive mode. In EGFX, Planar is codec 0x000A and NSCodec appears as a ClearCodec subcodec.

### Cited Findings
- RDP6_BITMAP_STREAM = FormatHeader (1 byte) + AlphaPlane (optional) + LumaOrRedPlane + OrangeChromaOrGreenPlane + GreenChromaOrBluePlane + 1-byte Pad when RLE=0. FormatHeader bits: CLL (3 bits, colour loss level; 0 = ARGB colour space, 1-7 = AYCoCg), CS (1 bit chroma subsampling; requires CLL > 0), RLE (1 bit, planes RLE-compressed), NA (1 bit, 1 = no alpha plane, alpha assumed 0xFF), 2 reserved bits — [MS-RDPEGDI RDP6_BITMAP_STREAM](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegdi/9b422f69-8e05-4c6d-b6fb-fa02ef75a8f2)
- Orange (Co) and green (Cg) chroma planes may be transformed by colour loss reduction (3.1.9.1.4) and chroma subsampling (3.1.9.1.3) — same page.
- Used for the older GDI bitmap path (Bitmap Update, Fast-Path Bitmap Update, Cache Bitmap Rev 1/2 orders) and as EGFX codec 0x000A — same page and the codec-ID listing above.
- NSCodec: converts ARGB to AYCoCg and compresses each plane separately; colorLossLevel in the capability set must be 1..7; ChromaSubsamplingLevel 0x00 off / 0x01 on; used when session colour depth is 32 bpp; each plane is RLE or raw; Co/Cg need 9-bit signed arithmetic — [MS-RDPNSC pages via search](https://msdn.microsoft.com/en-us/library/ff635316.aspx), [NSCodec Bitmap Compression 3.1.8](https://docs.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpnsc/d1fbd46e-57d7-4a4c-b5b6-d7e7a8d3dcc1) (search summaries, not full pages)
- NSCodec as a ClearCodec subcodec id 1 — [FreeRDP clear.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/clear.c)

### Inferences
- "Colour loss reduction" (dropping low bits of Co/Cg) plus chroma subsampling is the lossy knob; with CLL=0 and RLE it is lossless. Text stays sharp because luma/alpha are never reduced.

### Gaps
- RLE segment format (2.2.2.5.1.1, control byte nRunLength/cRawBytes), colour loss reduction shifts, and the exact use rules for Planar vs ClearCodec were not read. UNVERIFIED.
- MS-RDPNSC pages were seen only through search-result summaries (direct fetch of one URL 404'd).
- No published ratios.

## 3. AVC420: RFX_AVC420_BITMAP_STREAM, regionRects, quantQualityVals

### Takeaway
An AVC420 stream is one H.264 (Annex B, YUV420p) frame whose coded width/height are multiples of 16, plus a metablock listing the rectangles of the frame that are valid and a per-rectangle (qp, progressive flag, qualityVal). The client must crop by regionRects and treat the metadata as informational; decoding uses what is inside the H.264 stream. The p bit and qualityVal are the hooks for "this region is a coarse first pass, refinement follows".

### Cited Findings
- Stream is carried in RDPGFX_WIRE_TO_SURFACE_PDU_1 bitmapData or encapsulated in AVC444/AVC444v2 streams; width and height of the bitstream MUST be aligned to a multiple of 16 and MUST be cropped by the regionRects mask — [MS-RDPEGFX 2.2.4.4](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/5f12c20e-2ea1-4ad1-a2a0-019ee3893731)
- RFX_AVC420_METABLOCK: numRegionRects (4 bytes), regionRects (RDPGFX_RECT16[]), quantQualityVals (one RDPGFX_AVC420_QUANT_QUALITY per rect). "The data ... is purely informational and SHOULD NOT be used by the client when decoding"; the same information is in the H.264 stream — [MS-RDPEGFX 2.2.4.4.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/c4a67f2c-06a9-4ea6-b043-f708e7f57db8)
- RDPGFX_AVC420_QUANT_QUALITY: qpVal (1 byte) = qp (6 bits, H.264 quantisation parameter, range per ITU-T H.264 7.4.2.1.1/7.4.3 high profiles), r (1 bit, reserved), p (1 bit; 1 = region is progressively encoded); qualityVal (1 byte, 0..100) — [MS-RDPEGFX 2.2.4.4.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/bc54993f-2e3c-4285-b32b-58a4bf4cb02e)
- FreeRDP encoder side: every rect in a call gets the same QP (from h264->QP) and qualityVal = 100 - (QP & 0x3F); it does not vary QP per region, and does 64x64-tile change detection, falling back to whole region if more than 1080 tiles changed. Regions are aligned out to the 16-px macroblock grid to keep client chroma positions correct; the previous frame is kept outside the region (h264_keep_last_frame) — [FreeRDP h264.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/h264.c)
- xrdp uses a constant qp=23 and quality=100 per damage rect in out_RFX_AVC420_METABLOCK — [xrdp xrdp_encoder.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_encoder.c)
- Color conversion is specified in 3.3.8.3.1 (not read).

### Inferences
- The spec lets the server mark which parts of one H.264 frame are "new" (rects) while the rest of the surface keeps old pixels, i.e. partial-frame updates with a fixed H.264 reference. This is directly relevant to partial refresh on a hardware encoder: encode a full frame but tell the client only some macroblock-aligned rects are valid.
- The p bit tells the client "more refinement will follow for this region", but the spec says the metadata is informational. The actual refinement is just a later frame with lower qp for the same rect. No spec text I read describes the server procedure for refinement. (Gap.)

### Gaps
- The semantics of qualityVal beyond "0..100" (what Windows puts there, whether the client uses it) are not specified in what I read.
- Whether Windows lowers qp on idle regions (progressive refine) is not documented in what I found; only the p flag exists. No source found.
- 3.3.8.3.1 colour conversion (BT.709 full range per the RDP 10 blog) not read.

## 4. AVC444 and AVC444v2: LC field, luma/chroma frame split, v2 changes, luma-first-then-chroma

### Takeaway
A YUV444 picture is carried as two 4:2:0 H.264 frames encoded in one stream by one encoder/decoder: a main (luma) view that is a normal 4:2:0 picture, and an auxiliary (chroma) view that carries the chroma samples that 4:2:0 would have discarded. The 2-bit LC field says which views are present, so the server can send only the main view for fast-changing regions and send the aux view later (LC=2). Text benefits because red/blue fringes from chroma subsampling disappear once the aux frame lands. v2 only changes the auxiliary-view layout.

### Cited Findings
- Structure: avc420EncodedBitstreamInfo (4 bytes) = cbAvc420EncodedBitstream1 (30 bits) + LC (2 bits); then avc420EncodedBitstream1, optional avc420EncodedBitstream2, each an RFX_AVC420_BITMAP_STREAM. Both streams "MUST be encoded using the same MPEG-4 AVC/H.264 encoder and decoded by a single ... decoder as one stream" — [MS-RDPEGFX 2.2.4.5](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/844018a5-d717-4bc9-bddb-8b4d6be5dd3f)
- LC values: 0x0 = YUV420 in stream1 + Chroma420 in stream2; 0x1 = YUV420 only, "Chroma420 frame corresponding to the updates in the YUV420 frame is sent ... in subsequent frames if required"; 0x2 = Chroma420 only in stream1, must be combined with the decoded AVC stream from previous frames; 0x3 invalid — same page.
- AVC444v2 (2.2.4.6) is "identical ... except for the combination method of the YUV420 and Chroma420 views"; same LC table — [MS-RDPEGFX 2.2.4.6](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/3b337b87-f478-4786-a63b-97794aa72075)
- Combination (v1, 3.3.8.3.2): YUV444 packed into a main view and an auxiliary view built from areas B1..B7 at 16x16 macroblock level; B4 and B5 are interleaved in the chroma subframe on an 8-line basis (figures not available as text). For macroblocks in a received luma subframe's rects, colour conversion uses only the main view as plain YUV420p; for macroblocks in a received chroma subframe's rects, it uses Y/U/V from "the last corresponding rectangle in a luma subframe" together with the current chroma subframe; conversion runs on whole macroblocks and then the regionRects mask is applied — [MS-RDPEGFX 3.3.8.3.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/8131c1bc-1af8-4907-a05a-f72f4581160f)
- v2 (3.3.8.3.3): auxiliary view layout is different, areas B1..B9 across the full frame (instead of per-macroblock B1..B7); same colour-conversion rules — [MS-RDPEGFX 3.3.8.3.3](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/781406c3-5e24-4f2b-b6ff-42b76bf64f6d)
- Both v1 and v2: optional "reverse filter" threshold. Because of quantisation artefacts, if the inverse filter for a U or V pixel component changes the value by less than a cutoff of 30, the non-reversed value SHOULD be used; this step is optional for the decoder — same two pages.
- Codec IDs: AVC444 0x000E, AVC444v2 0x000F; Windows Server 2016 used original YUV444, Windows 10 used YUV444v2 — [RDP 10 AVC blog (search summary + reader comment)](https://techcommunity.microsoft.com/t5/security-compliance-and-identity/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588). The 0x000F value comes from a reader comment on that page, treat as UNVERIFIED against the spec codec table.
- FreeRDP (reference encoder): yuv444_context_encode writes the picture into two sets of 4:2:0 planes (main and aux); LC chosen from which views have changed rects: both = 0, main only = 1, aux only = 2, neither = nothing sent. v2 uses a separate diff function for the aux view (diff_tile_avc444v2_aux) because aux layout differs. AVC444 sets compressDropDisabled so both streams stay in step — [FreeRDP h264.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/h264.c)
- Microsoft's motivation: typical H.264 4:2:0 conversion drops chrominance and gives a "halo effect" on text; "we solved the challenge to get 4:4:4 quality text with 4:2:0 hardware encoders / decoders"; works with any hardware H.264 encoder exposed through a Media Foundation transform; up to 50 fps at 1440p claimed; client needs DXVA, DX11 GPU, H.264 decoder Level 4.1 and BT.709 full-range conversion, otherwise software decode — [RDP 10 AVC/H.264 improvements blog](https://techcommunity.microsoft.com/t5/security-compliance-and-identity/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588)
- Policies: "Prioritize H.264/AVC 444 Graphics mode for Remote Desktop connections" (RDSH: applies to full desktop sessions only, RemoteApp stays on proprietary codecs); "Configure H.264/AVC hardware encoding" (one encoder per remote monitor, falls back to software when exhausted). Verify via Event ID 162 ("AVC Available: 1 Initial Profile: 2048" means AVC444) and 170 (hardware encoder enabled: 1) in RemoteDesktopServices-RdpCoreTS — same blog.
- Azure Virtual Desktop doc: 4:2:0 is the default; to get 4:4:4 enable AVC full-screen encoding, "Prioritize H.264/AVC 444 Graphics mode" and set "Configure image quality for RemoteFX Adaptive Graphics" to High; 4:4:4 uses more bandwidth for the same frames — [AVD chroma 4:4:4](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-chroma-value-increase-4-4-4), [AVD graphics encoding](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-encoding)

### Inferences
- LC=1 then LC=2 later is the spec-sanctioned "luma now, chroma when idle" pattern: changing regions get cheap 4:2:0 frames; once a region is static, the chroma-only frame (aux view, which is much smaller as it is mostly flat in static content) restores 4:4:4 colour. The same region must have a previous luma frame (decoder combines with "last corresponding rectangle in a luma subframe").
- Because the aux view is itself an ordinary 4:2:0 H.264 frame fed through the same decoder, a hardware 4:2:0 encoder/decoder pair can be used unmodified. Cost: two frames' worth of encode/decode per full update.
- The threshold-30 rule hints that Microsoft saw quantisation noise in the aux stream producing worse results than keeping the subsampled value for small corrections, i.e. aux QP must be low enough or its corrections are ignored. (Inference only.)

### Gaps
- The exact sample mapping equations for B1..B7 (v1) and B1..B9 (v2) are in images on the spec pages and were not retrievable as text. UNVERIFIED. FreeRDP's yuv.c / primitives (not read) implement them.
- Why v2 was introduced (Microsoft rationale) is not stated in what I read; I only know it changes the aux layout. Open-source folklore says v1's aux view mixing broke chroma at the edges and v2 gives full-resolution U/V in whole rows/columns; I did not verify this and do not state it as fact.
- No Microsoft published bandwidth figure for AVC444 vs AVC420.
- Windows' server policy for choosing LC=0/1/2 is not documented (closed source).

## 5. Progressive RemoteFX (MS-RDPEGFX 2.2.4.2, RDPGFX_WIRE_TO_SURFACE_PDU_2)

### Takeaway
Progressive RemoteFX extends the RemoteFX DWT tile codec (64x64 tiles, 3-level DWT, quantisation, RLGR) with sub-band diffing and progressive refinement: a tile is first sent at coarse quantisation (TILE_FIRST), then upgrade blocks (TILE_UPGRADE) carry additional bit-planes of the same coefficients using SRL (simplified run-length) and raw passes until the tile reaches final quality, which can be lossless. FreeRDP decoder confirms the mechanics.

### Cited Findings
- Description: extends RemoteFX (MS-RDPRFX) by "sub-band diffing" (transmitting differences between DWT coefficients of consecutive frames) and progressive encoding ("transmission of low-quality images that are gradually refined") — [MS-RDPEGFX 3.1.8.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/219ffb6f-4c86-4dd9-bf13-79b29af9ae99)
- Transport: RFX_PROGRESSIVE_BITMAP_STREAM = array of RFX_PROGRESSIVE_DATABLOCKs, in WIRE_TO_SURFACE_PDU_2 — [MS-RDPEGFX 2.2.4.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/0796cf31-578c-4f47-b4d3-4f005eef63d3)
- RFX_PROGRESSIVE_REGION (blockType WBT_REGION 0xCCC4): tileSize MUST be 0x40; numRects; numQuant (0..7) RFX_COMPONENT_CODEC_QUANT tables (quantVals); numProgQuant RFX_PROGRESSIVE_CODEC_QUANT tables (quantProgVals); flags RFX_DWT_REDUCE_EXTRAPOLATE 0x01; tiles are blocks of type WBT_TILE_SIMPLE 0xCCC5, WBT_TILE_PROGRESSIVE_FIRST 0xCCC6 or WBT_TILE_PROGRESSIVE_UPGRADE 0xCCC7 — [MS-RDPEGFX 2.2.4.2.1.5](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/ffa9dcfc-610c-4cc5-86ba-d9435cfb37aa)
- RFX_PROGRESSIVE_CODEC_QUANT: quality (0..100, 100 = final target quality; decoder SHOULD ignore), then yQuantValues, cbQuantValues, crQuantValues (5 bytes each, i.e. 10 four-bit sub-band values) — [MS-RDPEGFX 2.2.4.2.1.5.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/773932d5-1d5b-4aef-8d0c-514c928b7d4c)
- RFX_PROGRESSIVE_TILE_UPGRADE (0xCCC7): quantIdxY/Cb/Cr (indices into quantVals), xIdx, yIdx (tile grid position), progressiveQuality (index into quantProgVals; 0xFF = full quality table, quality 100%, all coefficients zero), then per component ySrlLen/yRawLen/cbSrlLen/cbRawLen/crSrlLen/crRawLen (2 bytes each) and the SRL and Raw data "that MUST be added to the information currently stored by the decoder" — [MS-RDPEGFX 2.2.4.2.1.5.5](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/ed6495ce-0849-4718-96f4-84596cc57969)
- FreeRDP decoder detail: 64x64 tiles; 3-level inverse DWT; 4096 coefficients per component split in 10 sub-bands (HL1 31x33 ... LL3 9x9); quant values are 4-bit and must be 6..15; first pass stores bitPos = quant + progQuant; upgrade pass reads (previous bitPos - new bitPos) additional bits; for non-LL sub-bands, a coefficient already nonzero reads its next magnitude bits from the raw stream, a still-zero coefficient reads sign and magnitude from the SRL stream (adaptive zero/unary code); LL3 reads raw only; each upgrade increments tile->pass; simple tiles use quality 0xFF (full) — [FreeRDP progressive.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/progressive.c)
- FreeRDP's progressive ENCODER only emits SIMPLE tiles (no first/upgrade) — same file. xrdp also uses RFX progressive (WIRE_TO_SURFACE_2) with three fixed quantisation tables chosen by the connection type: ulq (modem/low broadband/satellite), lq (high broadband/WAN), std (LAN/auto); it does the same for non-progressive passes via rfxcodec_encode, i.e. no real refinement — [xrdp xrdp_encoder.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_encoder.c)
- Microsoft (Windows 8): natural-image codec supports progressive encoding; desktop-background example: first step compressed the image 77x, final (4th) step 15x overall; if the image changes before full quality, the low-quality image is cancelled so updates are fast; quality is per-frame adaptive (highest on LAN; lower on WAN to keep frame rate); progressive encoding starts at lower quality when bandwidth is constrained; GP "Configure image quality for RemoteFX Adaptive Graphics" Medium (default), High, Lossless ("preserves full color integrity but requires significant increase in bandwidth") — [RemoteFX Adaptive Graphics blog](https://techcommunity.microsoft.com/blog/microsoft-security-blog/remotefx-adaptive-graphics-in-windows-server-2012-and-windows-8/247454)

### Inferences
- Because upgrades add bits to coefficients already held at the client, refinement costs only the incremental information: no resending of the coarse layer. This is the structural property a block-based H.264 refine lacks (each re-encode of a static area must re-state the whole residual against the previous decoded frame; though a P-skip + lower QP update does something similar).
- Lossless is reached when the quantisation is reduced to zero shift in all sub-bands (the 0xFF "full table" index); I infer this but did not find spec text stating that a final lossless pass is mandatory. Windows only reaches it under the Lossless policy per the blog.
- RFX/DWT is not a good fit for hardware H.264 pipelines; the idea to borrow is the per-tile pass counter and cancel-on-change rule.

### Gaps
- Spec text for how the server schedules upgrades (3.2.x server processing, 3.1.8 / 3.2.8.1) was not read.
- Exact per-pass quality levels Windows uses (the 4 steps) beyond the 77x -> 15x example are not published.
- Number of numProgQuant tables and SRL coding details (2.2.4.2.1.5.x SRL coding is in MS-RDPEGFX 3.1.8.1.x, not read).

## 6. Alpha codec (briefly)

### Takeaway
RDPGFX_CODECID_ALPHA (0x000C) carries a surface's alpha channel separately, as ALPHACODEC_BITMAP_STREAM: raw bytes, or RLE segments.

### Cited Findings
- ALPHACODEC_BITMAP_STREAM (2.2.4.3): a "compressed" field; zero means raw alpha bytes in top-left to bottom-right order, nonzero means the segments field holds CLEARCODEC_ALPHA_RLE_SEGMENT structures (2.2.4.3.1) — [MS-RDPEGFX 2.2.4.3 via search](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/4c14f2a6-a025-476f-aa33-30f1718bd015)

### Inferences
- Used together with RFX progressive or AVC (which have no alpha) when a surface needs per-pixel transparency; irrelevant for opaque desktop capture.

### Gaps
- Page itself not fetched (only search snippet); usage rules unverified.

## 7. How the server classifies content and picks codecs

### Takeaway
The protocol only provides the menu. Microsoft documents a four-way runtime classification (text, synthetic image, natural image, video) with a dedicated codec per class (text codec, progressive image codec, H.264 for video), plus modes: mixed-mode (software encode) and full-screen H.264/AVC (420, 444). The decision logic inside Windows is not published beyond the pipeline description below. FreeRDP/xrdp implement only trivial selection.

### Cited Findings
- Windows 8 / Server 2012 RemoteFX Adaptive Graphics: "we detect the content type at runtime"; content types text, synthetic image, natural image, video; "Each type of content is encoded with a dedicated codec"; a new text codec ("text is the most common content type in Windows"); video via the Windows 8 H.264 encoder (RemoteFX Media Streaming); progressive codec for natural images; per-session encoding time is counted in Fair Share CPU scheduling — [RemoteFX Adaptive Graphics blog](https://techcommunity.microsoft.com/blog/microsoft-security-blog/remotefx-adaptive-graphics-in-windows-server-2012-and-windows-8/247454). Same post: GP "Configure RemoteFX Adaptive Graphics" selects an encoding configuration optimised for server scalability or bandwidth, chosen at runtime by default; vGPU sessions switch to a stack that pre-analyses the image and uses multiple codecs when bandwidth is the bottleneck.
- Windows 8.1: H.264 extended to images so the client can offload image decode to hardware; "only text decode continues to be performed on the CPU" — [RemoteFX H.264 improvements 8.1](https://techcommunity.microsoft.com/t5/security-compliance-and-identity/remotefx-h-264-codec-improvements-in-windows-8-1-and-windows/ba-p/247995)
- Current Azure Virtual Desktop doc (Direct Stream pipeline; the "mixed-mode" description): each frame passes image processors, a classifier and a codec. Step 1 detect whether the frame contains video, if so send to the video codec (AVC/H.264 in software). Step 2 image processors check for delta changes, motion, cache hits. Step 3 the classifier decides text vs image. Step 4 text and images get different codecs. "On average, approximately 80% of the graphics data for a remote session is text"; a custom text-optimised codec is used; images use AVC/H.264 or RemoteFX graphics depending on client; mixed-mode is software-encode only; full-screen video encoding (AVC/H.264 or HEVC/H.265) "performs worse than mixed-mode encoding when the screen content is largely text based"; HEVC allows 25-50% compression over AVC at equal quality (Microsoft claim); when part of the screen updates frequently it is encoded with AVC/H.264 under GPU encode; default chroma 4:2:0, 4:4:4 via GP — [AVD graphics encoding](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-encoding)
- "Build to lossless" as a phrase was not found in any source I fetched; the practical equivalent is progressive refinement ending in the Lossless image-quality policy (section 5).
- RDP 10 full-screen AVC444 mode: GP "Prioritize H.264/AVC 444 Graphics mode"; when enabled, AVC 444 is used if both sides support it — [RDP 10 AVC blog](https://techcommunity.microsoft.com/t5/security-compliance-and-identity/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588)
- FreeRDP: no content classification; avc420_compress/avc444_compress take regions from the caller and only choose LC from which views changed — [FreeRDP h264.c](https://raw.githubusercontent.com/FreeRDP/FreeRDP/master/libfreerdp/codec/h264.c). FreeRDP clear_compress picks NSCodec vs bands vs residual by colour count (section 1).
- xrdp codec selection order: JPEG; GFX H.264 (AVC420 only, NV12 capture, constant qp 23); non-GFX H.264 stub; GFX RFX progressive (quant table by connection type); non-GFX RFX. No AVC444, no Planar, no ClearCodec in that file — [xrdp xrdp_encoder.c](https://raw.githubusercontent.com/neutrinolabs/xrdp/devel/xrdp/xrdp_encoder.c)

### Inferences
- Windows' implied pipeline is: video detector (motion) -> H.264 for that region; delta/cache for unchanged; lossless-ish text codec for text; progressive image codec for photographic content. The architecture answers "which codec for which region" by region classification before encode, not by trying all codecs.
- Content-class split is how Microsoft gets text sharpness at low bitrate on lossy networks: text stays on a lossless/near-lossless path, only image/video is degraded.
- Microsoft's own doc says full-screen H.264 is worse than mixed-mode on text-heavy screens (at software encode). That is a published data point that pure H.264 on text is bandwidth-inefficient relative to a dedicated text path; no numbers given.

### Gaps
- Classifier internals (features, thresholds, region granularity) not published.
- Which codec the "custom text codec" in the AVD doc is (ClearCodec or other) not stated.
- Whether Windows drives its text path through ClearCodec or Planar (0x000A) in practice is not documented in what I read.

## 8. Published measurements

### Takeaway
Very few numbers exist. The ones found are Microsoft marketing-grade figures from 2012-2016 blog posts, with no methodology.

### Cited Findings
- Text codec: RDP7 400:1 vs RemoteFX text codec 500:1 (Knowledge Worker) — [Adaptive Graphics blog](https://techcommunity.microsoft.com/blog/microsoft-security-blog/remotefx-adaptive-graphics-in-windows-server-2012-and-windows-8/247454)
- Progressive image example: first step 77x, final step 15x compression overall (4 steps) — same post.
- Default bitmap cache 100 MB (Windows 8) ("sweet spot"); host rendering 32 bpp; target 30 FPS — same post.
- AVC444: up to 50 fps at 1440p on standard hardware — [RDP 10 AVC blog](https://techcommunity.microsoft.com/t5/security-compliance-and-identity/remote-desktop-protocol-rdp-10-avc-h-264-improvements-in-windows/ba-p/249588)
- About 80% of graphics data in a remote session is text — [AVD graphics encoding](https://learn.microsoft.com/en-us/azure/virtual-desktop/graphics-encoding)
- HEVC vs AVC: 25-50% compression gain (Microsoft claim) — same page.

### Inferences
- None of these allow a bits-per-text-region comparison between ClearCodec, AVC420 and AVC444; the product needs its own measurement (repo task #108 lossless corpus).

### Gaps
- No peer-reviewed paper on RDP codecs was searched for in depth or found; no independent measurements of ClearCodec, AVC444 vs AVC420, or progressive RFX vs H.264 were found. Searches done: spec pages, MS blogs, FreeRDP/xrdp source only.
- FreeRDP's yuv.c (actual AVC444 sample mapping), xrdp's AVC444 support (none in xrdp_encoder.c), and IronRDP's decoders were not read in full.

## Borrowable ideas for H.264/hardware-encoder text sharpness (synthesis, inference from the findings above)
- Luma-first, chroma-later (AVC444 LC=1 then LC=2): send 4:2:0 for changing regions; once static, send the chroma-correction view. Needs a hardware 4:2:0 encoder only. Source: sections 4.
- Region rects + macroblock-aligned partial update with a fixed reference (AVC420 regionRects, FreeRDP h264_align_region / keep_last_frame): update only changed 16x16-aligned areas. Source: section 3.
- Per-region qp with a progressive flag (RDPGFX_AVC420_QUANT_QUALITY): the protocol shape for "refine this rect at lower QP later"; clients may treat metadata as informational. Source: section 3.
- Lossless dictionary path for repeat content (ClearCodec glyph cache/V-bar cache): serve text repeats from a cache outside the video codec. Source: section 1.
- Classify before encoding; keep text on a non-lossy-degrading path under bandwidth pressure; cancel low-quality pass when content changes (RemoteFX progressive). Source: sections 5 and 7.
- Optional threshold-30 rule: do not apply small chroma corrections that are below quantisation noise. Source: section 4.
