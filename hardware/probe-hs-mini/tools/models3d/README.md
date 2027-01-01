# 3D models

The same model script as [probe-hs](../../../probe-hs/tools/models3d/), with two more builders: `SOT-23-5`
(ME6211C33M5G-N, U1) and `DFN-6_2x2mm_P0.65mm_EP0.9x1.6mm` (TLV75733PDRV, U10, after TI's DRV0006A outline).
`footprints.json` lists only the three parts that had no model when this board was copied from Rev B: U1, U10 and
U11 (TPS22917DBVR, on the SOT-23-6 builder). Every other part kept the model it had in Rev B.

1. Run `python models.py ../../probe-hs-mini-outputs/models3d/own` from this folder. It checks every model on the
   footprint's pads before it writes it.
2. Attach each file in Waffle with `butter.drop.attach-model` (MCP), on one part of each definition, from
   `probe-hs-mini-outputs/models3d/own/`.

TC1 (Tag-Connect pads) and JP1 (BOOT pads) are copper only and have no model; Waffle's STEP export puts a plain
box on them, which the pictures in `docs/` leave out.
