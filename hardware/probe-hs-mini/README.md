# probe-hs Rev B: the probe on a 38 × 20 mm board

The same probe as the full-size [probe-hs](../probe-hs/) (480 Mbit/s USB, SWD and JTAG from SPI, SWO, a virtual COM
port, target I/O from 1.2 to 5.5 V and switched 3.3 V target power), squeezed onto a four-layer board about a
third of the full-size board's area: 38 × 20 mm against 64 × 38 mm. The 10-pin Cortex Debug header is centred on
the right edge, the USB-C is flush with the left edge, and two M2 holes hold it in a case. The folder and the Waffle
project keep the board's working name, probe-hs-mini.

It follows Rev A, the full-size board that was built. The [probe-hs](../probe-hs/) folder now holds Rev A with its
target power redone, and this board started as a copy of that design, so "the full-size design" below means that
one. Its target-power fix is here too.

The design is a native Waffle EDA project: open `probe-hs-mini.waffle` in Waffle 0.8.8 or later.

![The board in 3D, from Waffle's STEP export](docs/3d-top.jpg)

![The routed board's top side, rendered by Waffle](docs/board-top.png)

![The bottom side, seen from below](docs/board-bottom.png)

**Status: designed and routed, not ordered.** Nothing here has been built. See [Before ordering](#before-ordering)
for what still needs a look.

## What changed from the full-size design

| | Full size | Rev B |
|---|---|---|
| Board | 64 × 38 mm, 2 layers | 38 × 20 mm, 4 layers: signals, GND plane, 3.3 V plane, signals (1.6 mm) |
| Target connectors | 10-pin 1.27 mm Cortex Debug and 20-pin 2.54 mm J-Link | 10-pin only, centred on the right edge; 20-pin cables through a new [target adapter](../target-adapter/), not designed yet: today's plugs into the 20-pin header |
| Translators | six 74LVC1T45GW | four: SWCLK/TCK, SWDIO/TMS, TDI (and VCOM TX), TDO/SWO. nTRST and VCOM RX went with the 20-pin header |
| Probe supply | AMS1117-3.3, SOT-223 | Microne ME6211C33M5G-N, SOT-23-5, 500 mA (LCSC C82942) |
| Target-power supply | AMS1117-3.3, SOT-223 | TLV75733P, 1 A, DFN-6 2 × 2 mm (U10, LCSC C55114419) |
| First programming | five test pads | Tag-Connect TC2030-NL pads (TC1): bare pads, nothing fitted |
| BOOT | tact switch | two bare pads on the bottom (JP1); short them while plugging in, for recovery only |
| Mounting | four M2 holes | two M2 holes, at (12.2, 2.6) and (26.5, 17.4) |
| Vias | 0.6 mm, 0.3 mm drill | 0.45 mm, 0.3 mm drill |
| Parts | 72 fitted | 60 fitted (TC1 and JP1 are copper only) |

Everything else is the full-size circuit: the CH32V305GBU6, its 12 MHz crystal, the USBLC6-2SC6, the TPS22917 load
switch and the green LED for target power, the reset FET, the sense dividers and the blue status LED.

**Tag-Connect pads (TC1)** follow Tag-Connect's TC2030 Cortex pinout, so a TC2030-CTX-NL cable on a 10-pin
programmer (a WCH-LinkE with a 10-pin adapter, or this probe) reaches the MCU's own debug port: 1 3.3 V, 2 SWDIO
(PA13), 3 NRST, 4 SWCLK (PA14), 5 GND, 6 not connected. The three holes are the cable's alignment pins (no
plating, no copper).

## Firmware changes from the full-size design

- **VCOM RX** has no line of its own: receive on the SWO/TDO line (J2 pin 6) with USART1 RX on PA8 when SWO
  isn't in use. The firmware doesn't do this yet; it listens on PC11.
- **PC11 and PD2** (VCOM RX and nTRST on the full-size design) are not connected. Leave them as inputs with pull-downs, or
  analog.
- **BOOT** is still PC3 with its internal pull-up; only the switch became two pads.
- Every other pin is as in the full-size design's [pin table](../probe-hs/README.md#firmware-notes).

## Before ordering

- **U10, checked against its maker's datasheet** (TECH PUBLIC, TPTLV757 series, read at LCSC as C55114419 on
  28 December 2026). The top-view pinout is 1 OUT, 2 ADJ, 3 GND, 4 EN, 5 NC, 6 IN, the same places as TI's DRV
  part and as this footprint. Pin 2 is "Output voltage adjust pin (NC when fixed output)" and TPTLV75733PDRVR is
  the fixed 3.3 V part, so it stays open, as does pin 5 ("No Internal Connection"). EN takes -0.3 V to VIN
  (absolute maximum 6.5 V), so tying it to VBUS is fine; the input range is 1.6 to 5.5 V. The datasheet draws the
  exposed pad but gives it no function; it is on GND here, as on TI's part. Its application circuit shows
  4.7 µF in and out: this board has 10 µF + 1 µF on VBUS and 22 µF + 1 µF on the output. The package is slightly
  different from TI's: leads 0.30 to 0.40 mm wide and 0.28 to 0.38 mm long, exposed pad 1.30 × 0.80 mm. This
  footprint's 0.3 × 0.725 mm lands and 1.6 × 0.9 mm pad still take it (lands 0.2 mm from the pad, paste on 83 %
  of the part's pad), so it was left as it is.
- **No paste** on the Tag-Connect and BOOT pads, which must stay flat: their land patterns have paste turned off.
  Check the paste layer in the gerbers.
- **U10's rotation at JLCPCB.** JLCPCB's land pattern for C55114419 has the pins along the top and bottom (pin 1
  bottom left), where Waffle's has them down the sides, so its placement needs 270° more than Waffle's: 90° on
  this board. `tools/jlc_upload.py` adds it; check that JLCPCB's placement preview shows its pin-1 dot at the
  bottom right of U10, beside the silk dot.
- **The project id** in `probe-hs-mini.waffle` is the same as `probe-hs.waffle`'s, because this project started as
  a copy of its files (renamed in Waffle). Waffle is happy with it; give it a new id if both are ever opened in one
  workspace.

## Ordering at JLCPCB

Run Waffle's **JLCPCB order** output job (revision A, into `jobs`), then

    python tools/jlc_upload.py probe-hs-mini-outputs/jobs/probe-hs-mini-A-JLCPCB-<date>

and upload `probe-hs-mini-Gerber.zip`, `BOM-probe-hs-mini-JLC-upload.csv` and `CPL-probe-hs-mini-JLC-upload.csv`.
The script is the full-size design's with this board's names: it leaves out TC1 and JP1, writes plain-ASCII values, adds JLCPCB's
rotation offsets by LCSC part (U10's included) and moves J1 to the centre of its pins. Order settings: 4 layers,
1.6 mm, lead-free HASL, 0.3 mm vias, Economic assembly on the top side, and Confirm Parts Placement, since JLCPCB
has no 3D model for J2.

Quote of 29 December 2026 for five assembled boards (after the pour change below; the same as on 28 December):
$7.00 for the boards and $60.86 for assembly ($20.08 parts, $27.81 for nine extended parts, $8.24 setup, $1.55
stencil, $1.82 placement, $0.45 placement check, $0.91 nitrogen reflow), $67.86 before shipping; 3 days for the
boards and 3 to 4 for assembly. All 26 parts lines matched and were in stock.

## The case

The two holes are 2.2 mm, non-plated, each with a 2.5 mm keep-out circle with no copper on any layer and no part
within 2.6 mm of the centre, room for an M2 screw head and washer or a heat-set insert boss.

**USB-C in front of a case wall.** The receptacle (HRO TYPE-C-31-M-12) is flush with the board edge. USB-IF's
guidance (Type-C Locking Connector Specification 1.0, Annex A) is that the surface a plug's moulding rests
against may sit at most 6.5 mm in front of the receptacle's mating datum, 6.2 mm recommended; plugs have
6.55 to 6.75 mm of metal shell in front of the moulding. The datum is about 4.85 mm behind the receptacle's
front face in the Type-C specification's reference drawing (HRO's drawing doesn't give it), which puts a plug's
moulding about 1.8 mm out from the board edge when it is fully home. So:

- a wall up to about 1.3 mm thick, touching the receptacle, needs only a slot for the metal shell (the
  receptacle mouth is 8.34 × 2.56 mm; print 9.0 × 3.2 mm or so, chamfered);
- a thicker wall needs a pocket in its outside face for the moulding (the specification allows up to
  12.35 × 6.5 mm; many cables are bigger, so 13.5 × 7.5 mm is safer) deep enough that its floor is no more than
  about 1.3 mm from the receptacle.

On a Rev A board (same receptacle, also flush) the gap between the receptacle face and a plugged-in cable's
moulding gives the real figure for this part.

## The Waffle project

| File | What it holds |
|---|---|
| `probe-hs-mini.waffle` | the project manifest: open this in Waffle |
| `Schematic.wsch` | the full-size design's sheet, without the parts listed above, with the new regulators, TC1 and JP1 |
| `Board layout.wpcb` | the board: outline, 4-layer stack-up, rules, every part placed and routed, the GND and 3.3 V planes |
| `libraries/` | the full-size design's library and the four new parts (ME6211C33M5G-N, TLV75733PDRVR, TC2030-NL, BOOT pads) |
| `docs/` | Waffle's renders: `board-top.png`, `board-bottom.png` (seen from below) and `board-3v3-layer.png` (inner layer 2); `3d-top.jpg` and `3d-bottom.jpg`, ray-traced from Waffle's STEP and GLB exports |
| `tools/jlc_upload.py` | turns Waffle's JLCPCB BOM and placement files into the ones to upload (see Ordering) |
| `models/`, `tools/models3d/` | the parts' 3D models as Waffle stores them, and the script that drew the three new ones |

The full-size design's unused library files (AMS1117-3.3, the tact switch, the test point, the 20-pin header, AO3401A, the PNP
transistor, the 1 × 7 pin header), and first copies of the BOOT and Tag-Connect parts (`BOOT pads.wlib`,
`BOOT-pads_2x1.0mm_P1.4mm.wlib`, `Tag-Connect_TC2030-NL.wlib`; the board uses `BOOT pads (2).wlib` and
`Tag-Connect TC2030-NL.wlib`) are still in `libraries/` and can be deleted in Waffle.

**New land patterns.** The SOT-23-5 (IPC SOT95P280X145-5N) and the DFN-6 (SON65P200X200X80-7N) come from Waffle's
IPC-7351B wizard. The TC2030-NL pads follow Tag-Connect's drawing: six 0.79 mm pads at 1.27 mm pitch in two rows,
one 0.99 mm hole on the pin-1 end and two on the other. The BOOT pads are two 1.0 mm round pads 1.4 mm apart.

**Placement.** The four translators sit in one column at 2.7 mm pitch, from the top TDI, TDO, SWDIO and SWCLK,
each with its two capacitors and two resistors in a row to its right, so their lines run
straight across to J2. The MCU's series and pull resistors and the crystal sit a little away from its pins,
leaving a ring for vias round it. Target power (U10, U11 and their capacitors) runs along the bottom edge.

## Routing and checks

**Routing.** 312 tracks and 141 vias (all 0.45 mm, 0.3 mm drill). Signals are 0.15 mm; GND and 3.3 V 0.2 to 0.4 mm
(the short links from pads to plane vias are 0.4 mm); VBUS, VTREF and the target-power lines 0.3 mm. Most of it is on the top layer (about 290 mm of track) and the
bottom (about 200 mm). Four short hops (SWDIO_B, TDI_A, VTREF and VTREF_SENSE, 17 mm together) run on the 3.3 V
plane layer; the plane is still one piece and every 3.3 V via reaches it. Inner layer 1 is solid GND.

Done by hand, through Waffle: the fan-out of the MCU's top, bottom and right sides (staggered vias, so its 0.4 mm
pins could all get out), the USB pair from J1 through U2 to the MCU, and the joins into the round Tag-Connect
pads. U2 was turned 180° to suit the pair, which crosses over once on the bottom layer
near J1. J1's A1 and A12 ground pins go into the plated shell
slots instead of vias, which sat too close to the slots. Both outer layers have a GND pour (0.2 mm clearance,
0.3 mm from the edge, dead copper removed). Every ground pad also has its own track to a via into the GND plane.

**Pour connections (29 December 2026).** The outer pours join ground pads solidly, without thermal reliefs: the
board is machine-assembled and reflowed, and with each ground pad's own via sitting in the relief gap the spokes
mostly could not reach anyway. Reliefs stay on the 0402 resistors and capacitors, so both ends of a small part heat
alike, and on J1, whose plated shell tabs may need a soldering iron. U10's exposed pad got two GND vias (0.3 mm,
in the pad, like U3's five), since it can make about 0.5 W at full target current. The pours also drop any part
that hangs on a neck narrower than 0.1 mm, JLCPCB's finest track: that took out the 0.07 mm sliver between R3's
pads and a few small areas, about 11 mm² on the top and 10 mm² on the bottom (most of it under the target-side
resistors, which the inner planes still cover). No part, hole or track moved; only the pours and the two vias
changed. The BOM and placement files are the same as before.

**Waffle's check: no errors.** What is left:

| Warning | Count | Why it stays |
|---|---|---|
| Starved thermal relief | 20 | 0402 and J1 ground pads, which keep their reliefs, where only one spoke or none reaches the pour; each has its own track to the GND plane |
| Unrouted | 2 | U2's pins 1 to 6 and 3 to 4 are joined inside the part (ST's USBLC6-2 datasheet, page 1), so the USB lines run through it |
| Symbol and footprint pins | 2 | J1 and Y1 carry the full-size design's pin naming (J1's symbol pins by name, Y1's fourth pad unnamed); every pad still has its net |

**Vias.** The board was routed with 0.2 mm drills, but at JLCPCB a 0.2 mm via makes them add a 4-wire Kelvin
test and TG155 laminate: five bare boards cost $43.66 that way against $7.10 with 0.3 mm drills (28 December
2026). The pads stayed 0.45 mm, so every via kept its place and every copper gap; only the drill changed, through
Waffle, and the via rule now asks for 0.3 mm. The closest holes are now 0.2 mm apart (two GND vias between U3 and U5), JLCPCB's
via hole-to-hole minimum, and the 0.075 mm rings are what JLCPCB's 0.3/0.45 mm via gives (Waffle lists each as a
hint). One 3.3 V via beside U3's pin 21 moved 0.05 mm left so its hole stays 0.1 mm off the pad.

Three rules were added for this board: vias in the exposed pads of U3 and U10 are allowed (U3's five thermal vias
of the maker's land pattern and U10's two), the top pour may leave a pad without spokes, since every such pad
has its own via, and the 0402 parts and J1 keep thermal reliefs where everything else joins the pours solidly. Passive parts carry no silk names: at 1 mm, JLCPCB's smallest legible text, there
isn't room for them between 0402 parts. The ICs, connectors and D2 keep theirs where Waffle found room (D1, TC1, U5, U7,
U10 and U11 have none); Waffle's assembly drawing has every designator.
