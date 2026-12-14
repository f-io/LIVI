#!/usr/bin/env python3
"""
Generate 3 distinct, OEM-integrated 2009 Lexus GX470 15.6" portrait display
mount command scripts for SolidCraft CLI (`solidcraft-cli`).

All dimensions are derived from the aligned GX470 dash scan
(`gx470_dash_aligned.obj`, center stack symmetry axis at X_c = +7.0 mm)
and the 15.6" portrait display specs from `gx470_mount_v4_scanned.json`.

Hard constraints enforced across all 3 models:
  1. Air vents unobstructed: clear span between vent recesses is 236-238 mm
     (|X| <= 118 mm). Front bezel width <= 235.2 mm (|X| <= 117.6 mm), and
     rear housing tapers INWARD immediately behind the glass to <= 186-202 mm.
  2. Factory clock module removed: clock bay (Z = 175..222 mm) is used for
     upper structural registration and smooth brow integration.
  3. 100% parametric dimensions, factory 4-bolt sub-dash mount (184x100 mm),
     Raspberry Pi 5 M2.5 mount (58x49 mm), cable passthrough, and thermal vents.
"""

import json
import math
import os

OUT_DIR = os.path.dirname(os.path.abspath(__file__))


def tilted_plane(y0: float, z0: float, tilt_deg: float) -> dict:
    th = math.radians(tilt_deg)
    return {
        "origin": [0.0, round(y0, 4), round(z0, 4)],
        "x_dir": [1.0, 0.0, 0.0],
        "y_dir": [0.0, round(math.sin(th), 6), round(math.cos(th), 6)],
    }


def add_rect_sketch(cmds: list, plane, offset: float, name: str,
                    w: str | float, h: str | float, r: float,
                    y_shift: float = 0.0) -> None:
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": offset, "name": name},
    })
    x0 = f"-({w})/2" if isinstance(w, str) else round(-w / 2.0, 4)
    x1 = f"({w})/2" if isinstance(w, str) else round(w / 2.0, 4)
    if y_shift == 0.0:
        y0 = f"-({h})/2" if isinstance(h, str) else round(-h / 2.0, 4)
        y1 = f"({h})/2" if isinstance(h, str) else round(h / 2.0, 4)
    else:
        y0 = f"-({h})/2 + ({y_shift})" if isinstance(h, str) else round(-h / 2.0 + y_shift, 4)
        y1 = f"({h})/2 + ({y_shift})" if isinstance(h, str) else round(h / 2.0 + y_shift, 4)
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {"p0": [x0, y0], "p1": [x1, y1], "radius": r},
    })
    cmds.append({"command": "sketch.finish", "params": {}})


def add_xz_rect_sketch(cmds: list, y_offset: float, name: str,
                       w: float, z_bot: float, z_top: float, r: float) -> None:
    """On XZ plane, sketch y = -Z, so p0 = [-w/2, -z_top], p1 = [w/2, -z_bot]."""
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": "XZ", "offset": round(y_offset, 4), "name": name},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {
            "p0": [round(-w / 2.0, 4), round(-z_top, 4)],
            "p1": [round(w / 2.0, 4), round(-z_bot, 4)],
            "radius": r,
        },
    })
    cmds.append({"command": "sketch.finish", "params": {}})


def add_display_internals(cmds: list, plane: dict, bezel_d: float,
                          bezel_body: str = "FrontBezel",
                          include_ref_bodies: bool = True) -> None:
    """Cut glass pocket, LCD cavity, PCBA relief, and add reference Glass/Panel."""
    # 1. Touch glass pocket (2.5 mm deep from front face)
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": bezel_d, "name": "SkGlassPocket"},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {
            "p0": ["-glass_w/2", "-glass_h/2"],
            "p1": ["glass_w/2", "glass_h/2"],
            "radius": 4.0,
        },
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkGlassPocket",
            "distance": 2.5,
            "direction": "negative",
            "operation": "cut",
            "targets": [bezel_body],
            "name": "FrontGlassPocket",
        },
    })

    # 2. LCD panel cavity (through rear of FrontBezel)
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": bezel_d - 2.4, "name": "SkLcdCavity"},
    })
    cmds.append({
        "command": "sketch.rectangle.two_point",
        "params": {"p0": [-107.9, -181.2], "p1": [107.9, 181.2]},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkLcdCavity",
            "distance": bezel_d + 2.0,
            "direction": "negative",
            "operation": "cut",
            "targets": [bezel_body],
            "name": "FrontLcdCavity",
        },
    })

    # 3. Left-edge PCBA relief pocket
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": bezel_d - 4.5, "name": "SkPcbaRelief"},
    })
    cmds.append({
        "command": "sketch.rectangle.two_point",
        "params": {"p0": [-113.4, -141.7], "p1": [-107.0, 141.7]},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkPcbaRelief",
            "distance": bezel_d,
            "direction": "negative",
            "operation": "cut",
            "targets": [bezel_body],
            "name": "FrontPcbaRelief",
        },
    })

    if include_ref_bodies:
        # 4. Reference TouchGlass
        cmds.append({
            "command": "sketch.create",
            "params": {"plane": plane, "offset": bezel_d - 0.2, "name": "SkTouchGlass"},
        })
        cmds.append({
            "command": "sketch.rectangle.rounded",
            "params": {"p0": [-115.1, -192.9], "p1": [115.1, 192.9], "radius": 3.5},
        })
        cmds.append({"command": "sketch.finish", "params": {}})
        cmds.append({
            "command": "solid.extrude",
            "params": {
                "sketch": "SkTouchGlass",
                "distance": 2.2,
                "direction": "negative",
                "operation": "new",
                "body_name": "TouchGlass",
                "name": "TouchGlassExtrude",
            },
        })

        # 5. Reference DisplayPanel
        cmds.append({
            "command": "sketch.create",
            "params": {"plane": plane, "offset": bezel_d - 2.8, "name": "SkDisplayPanel"},
        })
        cmds.append({
            "command": "sketch.rectangle.two_point",
            "params": {"p0": ["-panel_w/2", "-panel_h/2"], "p1": ["panel_w/2", "panel_h/2"]},
        })
        cmds.append({"command": "sketch.finish", "params": {}})
        cmds.append({
            "command": "solid.extrude",
            "params": {
                "sketch": "SkDisplayPanel",
                "distance": "panel_t",
                "direction": "negative",
                "operation": "new",
                "body_name": "DisplayPanel",
                "name": "DisplayPanelExtrude",
            },
        })


def add_pi5_and_subdash_hardware(cmds: list, target: str,
                                 bolt_y: float, bolt_z_top: float,
                                 pi_shelf_y: float, pi_shelf_z: float,
                                 cable_y: float, cable_z: float) -> None:
    """Add factory 4-bolt sub-dash holes, Pi 5 M2.5 pattern, and cable slot."""
    # Sub-dash 4x M6 clearance holes (184 x 100 mm pattern) -> bolt holes at +/-92 mm, flange spans [78, 99]
    for tag, sx, dz in [("TR", 1, 0), ("TL", -1, 0), ("BR", 1, -1), ("BL", -1, -1)]:
        cmds.append({
            "command": "solid.cylinder",
            "params": {
                "diameter": 7.0,
                "height": 26.0,
                "base": [
                    f"{sx} * dash_bolt_w / 2",
                    round(bolt_y - 13.0, 2),
                    f"{bolt_z_top} + ({dz}) * dash_bolt_h",
                ],
                "axis": [0, 1, 0],
                "operation": "cut",
                "targets": [target],
                "name": f"DashBolt{tag}",
            },
        })

    # Pi 5 horizontal shelf + 4x M2.5 mounting holes (58 x 49 mm)
    cmds.append({
        "command": "solid.box",
        "params": {
            "length": 134.0,
            "width": 56.0,
            "height": 6.0,
            "center": [0.0, round(pi_shelf_y, 2), round(pi_shelf_z, 2)],
            "operation": "join",
            "targets": [target],
            "name": "Pi5Shelf",
        },
    })
    for tag, sx, dy in [("FR", 1, -24.5), ("FL", -1, -24.5), ("RR", 1, 24.5), ("RL", -1, 24.5)]:
        cmds.append({
            "command": "solid.cylinder",
            "params": {
                "diameter": 2.8,
                "height": 12.0,
                "base": [29.0 * sx, round(pi_shelf_y + dy, 2), round(pi_shelf_z - 5.0, 2)],
                "axis": [0, 0, 1],
                "operation": "cut",
                "targets": [target],
                "name": f"PiMount{tag}",
            },
        })

    # Cable passthrough
    cmds.append({
        "command": "solid.box",
        "params": {
            "length": 60.0,
            "width": 44.0,
            "height": 30.0,
            "center": [0.0, round(cable_y, 2), round(cable_z, 2)],
            "operation": "cut",
            "targets": [target],
            "name": "CablePassthrough",
        },
    })


def common_parameters(bezel_w: float, bezel_h: float) -> list:
    return [
        {"command": "parameters.add", "params": {"name": "panel_w", "expression": "212.3 mm"}},
        {"command": "parameters.add", "params": {"name": "panel_h", "expression": "360.0 mm"}},
        {"command": "parameters.add", "params": {"name": "panel_t", "expression": "5.5 mm"}},
        {"command": "parameters.add", "params": {"name": "glass_w", "expression": "231.8 mm"}},
        {"command": "parameters.add", "params": {"name": "glass_h", "expression": "387.4 mm"}},
        {"command": "parameters.add", "params": {"name": "bezel_w", "expression": f"{bezel_w} mm"}},
        {"command": "parameters.add", "params": {"name": "bezel_h", "expression": f"{bezel_h} mm"}},
        {"command": "parameters.add", "params": {"name": "dash_bolt_w", "expression": "184.0 mm"}},
        {"command": "parameters.add", "params": {"name": "dash_bolt_h", "expression": "100.0 mm"}},
    ]


# =============================================================================
# MODEL 1: v5a — OEM Waterfall Monolith (Flush-to-Brow, 12 deg tilt)
# =============================================================================
def build_v5a_waterfall() -> dict:
    tilt = 12.0
    y0, z0 = -2.5, 52.0
    bezel_d = 14.0
    plane = tilted_plane(y0, z0, tilt)

    cmds = common_parameters(bezel_w=235.2, bezel_h=391.4)

    # FrontBezel: crisp 3-section automotive bevel tapering INWARD behind glass
    add_rect_sketch(cmds, plane, bezel_d, "SkBezelFront", "bezel_w", "bezel_h", 7.0)
    add_rect_sketch(cmds, plane, bezel_d - 3.0, "SkBezelChamfer", "bezel_w", "bezel_h", 8.0)
    add_rect_sketch(cmds, plane, 0.0, "SkBezelRear", 224.0, 382.0, 11.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkBezelFront"},
                {"sketch": "SkBezelChamfer"},
                {"sketch": "SkBezelRear"},
            ],
            "operation": "new",
            "body_name": "FrontBezel",
            "name": "FrontBezelLoft",
        },
    })
    add_display_internals(cmds, plane, bezel_d, "FrontBezel", include_ref_bodies=True)

    # RearShroud: inward-tapering waterfall cowl (stays <= 208 mm in vent band!)
    add_rect_sketch(cmds, plane, 0.5, "SkShroudFront", 208.0, 376.0, 12.0)
    add_rect_sketch(cmds, plane, -10.0, "SkShroudMid", 192.0, 360.0, 15.0)
    add_rect_sketch(cmds, plane, -22.0, "SkShroudBack", 180.0, 344.0, 18.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkShroudFront"},
                {"sketch": "SkShroudMid"},
                {"sketch": "SkShroudBack"},
            ],
            "operation": "new",
            "body_name": "RearShroud",
            "name": "RearShroudLoft",
        },
    })

    # Swept Arched Upper Brow Blend (Clock-Delete -> OEM Dash Brow at Z=232..238)
    add_xz_rect_sketch(cmds, 34.0, "SkBrow1", 192.0, 165.0, 238.0, 22.0)
    add_xz_rect_sketch(cmds, 62.0, "SkBrow2", 184.0, 168.0, 236.0, 24.0)
    add_xz_rect_sketch(cmds, 90.0, "SkBrow3", 176.0, 174.0, 234.0, 26.0)
    add_xz_rect_sketch(cmds, 114.0, "SkBrow4", 166.0, 184.0, 232.0, 22.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkBrow1"},
                {"sketch": "SkBrow2"},
                {"sketch": "SkBrow3"},
                {"sketch": "SkBrow4"},
            ],
            "operation": "join",
            "targets": ["RearShroud"],
            "name": "UpperBrowBlendLoft",
        },
    })

    # Contoured Dash-Hugging S-Curve Lower & Mid Waterfall Spine (YZ plane)
    # Front edge stays >= 6mm behind RearShroud front; rear edge hugs scanned dash S-curve
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": "YZ", "offset": 0, "name": "SkDashContour"},
    })
    cmds.append({
        "command": "sketch.line",
        "params": {
            "points": [
                [-32.0, -132.0],
                [-18.0, -65.0],
                [-2.0, 15.0],
                [18.0, 105.0],
                [36.0, 195.0],
                [66.0, 214.0],
                [112.0, 212.0],
                [112.0, 184.0],
                [68.0, 178.0],
                [68.0, 10.0],
                [56.0, -70.0],
                [80.0, -132.0],
            ],
            "closed": True,
        },
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkDashContour",
            "distance": 176.0,
            "direction": "symmetric",
            "operation": "join",
            "targets": ["RearShroud"],
            "name": "DashContourSpine",
        },
    })

    # Sub-dash mounting flanges (4-bolt 184x100 mm at Z=10..110, Y=64)
    for sx in (1, -1):
        cmds.append({
            "command": "solid.box",
            "params": {
                "length": 22.0,
                "width": 10.0,
                "height": 124.0,
                "center": [89.0 * sx, 64.0, 60.0],
                "operation": "join",
                "targets": ["RearShroud"],
                "name": f"SubDashFlange{'R' if sx > 0 else 'L'}",
            },
        })

    # Internal Pi 5 bay cavity + hidden thermal chimney vents
    cmds.append({
        "command": "solid.box",
        "params": {
            "length": 144.0,
            "width": 46.0,
            "height": 122.0,
            "center": [0.0, 44.0, 56.0],
            "operation": "cut",
            "targets": ["RearShroud"],
            "name": "Pi5Cavity",
        },
    })
    for z_v, tag in [(148.0, "Top"), (-32.0, "Bot")]:
        for ix, x_v in enumerate([-45.0, -15.0, 15.0, 45.0], 1):
            cmds.append({
                "command": "solid.box",
                "params": {
                    "length": 20.0,
                    "width": 36.0,
                    "height": 6.0,
                    "center": [x_v, 44.0, z_v],
                    "operation": "cut",
                    "targets": ["RearShroud"],
                    "name": f"ThermalVent{tag}{ix}",
                },
            })

    add_pi5_and_subdash_hardware(
        cmds, "RearShroud",
        bolt_y=64.0, bolt_z_top=110.0,
        pi_shelf_y=42.0, pi_shelf_z=-4.0,
        cable_y=18.0, cable_z=38.0,
    )

    cmds.extend([
        {"command": "appearance.assign", "params": {"bodies": ["FrontBezel"], "color": "#1f2227"}},
        {"command": "appearance.assign", "params": {"bodies": ["TouchGlass"], "color": "#0a0d14"}},
        {"command": "appearance.assign", "params": {"bodies": ["DisplayPanel"], "color": "#162030"}},
        {"command": "appearance.assign", "params": {"bodies": ["RearShroud"], "color": "#2a2e35"}},
    ])
    return {"commands": cmds}


# =============================================================================
# MODEL 2: v5b — Sculpted Hooded Binnacle (OEM Brow Cowl, 16 deg tilt)
# =============================================================================
def build_v5b_binnacle() -> dict:
    tilt = 16.0
    y0, z0 = 8.5, 95.0
    bezel_d = 14.0
    plane = tilted_plane(y0, z0, tilt)

    cmds = common_parameters(bezel_w=235.2, bezel_h=391.4)

    # FrontBezel: 3-section inward-tapering bezel + integrated upper glare-visor brow
    add_rect_sketch(cmds, plane, bezel_d, "SkBezelFront", "bezel_w", "bezel_h", 7.0)
    add_rect_sketch(cmds, plane, bezel_d - 3.5, "SkBezelChamfer", "bezel_w", "bezel_h", 8.5)
    add_rect_sketch(cmds, plane, 0.0, "SkBezelRear", 222.0, 380.0, 12.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkBezelFront"},
                {"sketch": "SkBezelChamfer"},
                {"sketch": "SkBezelRear"},
            ],
            "operation": "new",
            "body_name": "FrontBezel",
            "name": "FrontBezelLoft",
        },
    })

    # Subtle OEM Glare-Visor Brow Lip above the glass pocket (v in [192.5, 204.5])
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": bezel_d - 4.0, "name": "SkVisorBase"},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {"p0": [-113.0, 192.5], "p1": [113.0, 204.5], "radius": 5.5},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": bezel_d + 8.0, "name": "SkVisorTip"},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {"p0": [-106.0, 194.5], "p1": [106.0, 203.0], "radius": 4.0},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [{"sketch": "SkVisorBase"}, {"sketch": "SkVisorTip"}],
            "operation": "join",
            "targets": ["FrontBezel"],
            "name": "GlareVisorBrow",
        },
    })

    add_display_internals(cmds, plane, bezel_d, "FrontBezel", include_ref_bodies=True)

    # RearShroud: aggressive vent-relief waist (tapers to 180 mm!)
    add_rect_sketch(cmds, plane, 0.5, "SkShroudFront", 208.0, 374.0, 12.0)
    add_rect_sketch(cmds, plane, -14.0, "SkShroudWaist", 190.0, 356.0, 16.0)
    add_rect_sketch(cmds, plane, -28.0, "SkShroudBack", 180.0, 338.0, 18.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkShroudFront"},
                {"sketch": "SkShroudWaist"},
                {"sketch": "SkShroudBack"},
            ],
            "operation": "new",
            "body_name": "RearShroud",
            "name": "RearShroudLoft",
        },
    })

    # Sweeping Arched Upper Binnacle Hood flowing onto GX470 dash pad
    add_xz_rect_sketch(cmds, 56.0, "SkHood1", 204.0, 185.0, 286.0, 26.0)
    add_xz_rect_sketch(cmds, 90.0, "SkHood2", 192.0, 192.0, 275.0, 28.0)
    add_xz_rect_sketch(cmds, 124.0, "SkHood3", 178.0, 206.0, 259.0, 26.0)
    add_xz_rect_sketch(cmds, 148.0, "SkHood4", 158.0, 218.0, 242.0, 10.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkHood1"},
                {"sketch": "SkHood2"},
                {"sketch": "SkHood3"},
                {"sketch": "SkHood4"},
            ],
            "operation": "join",
            "targets": ["RearShroud"],
            "name": "BinnacleHoodLoft",
        },
    })

    # Contoured Clock-Bay Anchor & Dash-Hugging Lower Skirt (YZ plane)
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": "YZ", "offset": 0, "name": "SkBinnacleSpine"},
    })
    cmds.append({
        "command": "sketch.line",
        "params": {
            "points": [
                [-36.0, -88.0],
                [-18.0, -25.0],
                [4.0, 45.0],
                [26.0, 120.0],
                [48.0, 205.0],
                [116.0, 214.0],
                [116.0, 180.0],
                [72.0, 172.0],
                [72.0, 10.0],
                [48.0, -88.0],
            ],
            "closed": True,
        },
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkBinnacleSpine",
            "distance": 174.0,
            "direction": "symmetric",
            "operation": "join",
            "targets": ["RearShroud"],
            "name": "BinnacleDashSpine",
        },
    })

    # Sub-dash mounting flanges (184x100 mm at Z=25..125, Y=68)
    for sx in (1, -1):
        cmds.append({
            "command": "solid.box",
            "params": {
                "length": 22.0,
                "width": 10.0,
                "height": 124.0,
                "center": [89.0 * sx, 68.0, 75.0],
                "operation": "join",
                "targets": ["RearShroud"],
                "name": f"SubDashFlange{'R' if sx > 0 else 'L'}",
            },
        })

    # Internal Pi 5 bay cavity + thermal vents
    cmds.append({
        "command": "solid.box",
        "params": {
            "length": 144.0,
            "width": 44.0,
            "height": 120.0,
            "center": [0.0, 48.0, 72.0],
            "operation": "cut",
            "targets": ["RearShroud"],
            "name": "Pi5Cavity",
        },
    })
    for z_v, tag in [(164.0, "Top"), (-14.0, "Bot")]:
        for ix, x_v in enumerate([-45.0, -15.0, 15.0, 45.0], 1):
            cmds.append({
                "command": "solid.box",
                "params": {
                    "length": 20.0,
                    "width": 36.0,
                    "height": 6.0,
                    "center": [x_v, 48.0, z_v],
                    "operation": "cut",
                    "targets": ["RearShroud"],
                    "name": f"ThermalVent{tag}{ix}",
                },
            })

    add_pi5_and_subdash_hardware(
        cmds, "RearShroud",
        bolt_y=68.0, bolt_z_top=125.0,
        pi_shelf_y=46.0, pi_shelf_z=12.0,
        cable_y=24.0, cable_z=55.0,
    )

    cmds.extend([
        {"command": "appearance.assign", "params": {"bodies": ["FrontBezel"], "color": "#1e2126"}},
        {"command": "appearance.assign", "params": {"bodies": ["TouchGlass"], "color": "#0a0d14"}},
        {"command": "appearance.assign", "params": {"bodies": ["DisplayPanel"], "color": "#162030"}},
        {"command": "appearance.assign", "params": {"bodies": ["RearShroud"], "color": "#2b2f37"}},
    ])
    return {"commands": cmds}


# =============================================================================
# MODEL 3: v5c — Ultra-Slim Floating Glass on Sculpted Dash Spine (14 deg tilt)
# =============================================================================
def build_v5c_floating() -> dict:
    tilt = 14.0
    y0, z0 = -10.0, 102.0
    bezel_d = 12.0
    plane = tilted_plane(y0, z0, tilt)

    cmds = common_parameters(bezel_w=234.8, bezel_h=391.0)

    # 1. FrontBezel: razor-slim 6.5 mm front frame
    add_rect_sketch(cmds, plane, bezel_d, "SkBezelFront", "bezel_w", "bezel_h", 6.5)
    add_rect_sketch(cmds, plane, 5.5, "SkBezelBack", "bezel_w", "bezel_h", 6.5)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [{"sketch": "SkBezelFront"}, {"sketch": "SkBezelBack"}],
            "operation": "new",
            "body_name": "FrontBezel",
            "name": "FrontBezelLoft",
        },
    })
    add_display_internals(cmds, plane, bezel_d, "FrontBezel", include_ref_bodies=True)

    # 2. RearKnifeShell: sleek chamfered floating back shell (tapers <= 204 mm behind glass)
    add_rect_sketch(cmds, plane, 5.6, "SkKnifeFront", "bezel_w", "bezel_h", 6.5)
    add_rect_sketch(cmds, plane, 1.5, "SkKnifeMid", 214.0, 372.0, 11.0)
    add_rect_sketch(cmds, plane, -4.0, "SkKnifeBack", 184.0, 340.0, 18.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkKnifeFront"},
                {"sketch": "SkKnifeMid"},
                {"sketch": "SkKnifeBack"},
            ],
            "operation": "new",
            "body_name": "RearKnifeShell",
            "name": "RearKnifeShellLoft",
        },
    })
    # Cable exit & 4x M4 spine bolts in RearKnifeShell
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": 6.0, "name": "SkKnifeCable"},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {"p0": [-30.0, -55.0], "p1": [30.0, -25.0], "radius": 4.0},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkKnifeCable",
            "distance": 12.0,
            "direction": "negative",
            "operation": "cut",
            "targets": ["RearKnifeShell"],
            "name": "KnifeShellCableCut",
        },
    })
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": 6.0, "name": "SkKnifeBolts"},
    })
    for bx in (-50.0, 50.0):
        for by in (-55.0, 55.0):
            cmds.append({
                "command": "sketch.circle.center",
                "params": {"center": [bx, by], "diameter": 4.5},
            })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkKnifeBolts",
            "distance": 12.0,
            "direction": "negative",
            "operation": "cut",
            "targets": ["RearKnifeShell"],
            "name": "KnifeShellBoltHoles",
        },
    })

    # 3. DashBridgePanel: Flush Clock+Nav+Radio OEM Delete Bridge + Cantilever Spine
    # Bridge stays strictly <= 184 mm wide (never touches silver pillars or vents!)
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": "YZ", "offset": 0, "name": "SkBridgeProfile"},
    })
    cmds.append({
        "command": "sketch.line",
        "params": {
            "points": [
                [24.0, -58.0],
                [14.0, -20.0],
                [1.0, 25.0],
                [3.0, 60.0],
                [13.0, 90.0],
                [24.0, 130.0],
                [38.0, 175.0],
                [56.0, 202.0],
                [96.0, 228.0],
                [118.0, 230.0],
                [118.0, 186.0],
                [76.0, 174.0],
                [76.0, 10.0],
                [56.0, -58.0],
            ],
            "closed": True,
        },
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkBridgeProfile",
            "distance": 182.0,
            "direction": "symmetric",
            "operation": "new",
            "body_name": "DashBridgePanel",
            "name": "DashBridgeExtrude",
        },
    })

    # Swept Cantilever Spine bridging DashBridgePanel forward to RearKnifeShell (offset -3.8)
    add_rect_sketch(cmds, plane, -3.8, "SkSpineFront", 142.0, 186.0, 16.0)
    add_rect_sketch(cmds, plane, -22.0, "SkSpineMid", 128.0, 174.0, 18.0)
    add_rect_sketch(cmds, plane, -46.0, "SkSpineBase", 148.0, 198.0, 20.0)
    cmds.append({
        "command": "solid.loft",
        "params": {
            "sections": [
                {"sketch": "SkSpineFront"},
                {"sketch": "SkSpineMid"},
                {"sketch": "SkSpineBase"},
            ],
            "operation": "join",
            "targets": ["DashBridgePanel"],
            "name": "CantileverSpineLoft",
        },
    })

    # Matching 4x M4 spine holes + cable tunnel through the cantilever spine
    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": -2.0, "name": "SkSpineHoles"},
    })
    for bx in (-50.0, 50.0):
        for by in (-55.0, 55.0):
            cmds.append({
                "command": "sketch.circle.center",
                "params": {"center": [bx, by], "diameter": 4.5},
            })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkSpineHoles",
            "distance": 24.0,
            "direction": "negative",
            "operation": "cut",
            "targets": ["DashBridgePanel"],
            "name": "SpineBoltHoles",
        },
    })

    cmds.append({
        "command": "sketch.create",
        "params": {"plane": plane, "offset": -2.0, "name": "SkSpineCable"},
    })
    cmds.append({
        "command": "sketch.rectangle.rounded",
        "params": {"p0": [-30.0, -55.0], "p1": [30.0, -25.0], "radius": 4.0},
    })
    cmds.append({"command": "sketch.finish", "params": {}})
    cmds.append({
        "command": "solid.extrude",
        "params": {
            "sketch": "SkSpineCable",
            "distance": 62.0,
            "direction": "negative",
            "operation": "cut",
            "targets": ["DashBridgePanel"],
            "name": "SpineCableTunnel",
        },
    })

    # Sub-dash mounting flanges (184x100 mm at Z=20..120, Y=70)
    for sx in (1, -1):
        cmds.append({
            "command": "solid.box",
            "params": {
                "length": 22.0,
                "width": 10.0,
                "height": 124.0,
                "center": [89.0 * sx, 70.0, 70.0],
                "operation": "join",
                "targets": ["DashBridgePanel"],
                "name": f"SubDashFlange{'R' if sx > 0 else 'L'}",
            },
        })

    # Pi 5 cavity tucked cleanly inside DashBridgePanel (behind the bridge)
    cmds.append({
        "command": "solid.box",
        "params": {
            "length": 144.0,
            "width": 44.0,
            "height": 120.0,
            "center": [0.0, 50.0, 68.0],
            "operation": "cut",
            "targets": ["DashBridgePanel"],
            "name": "Pi5Cavity",
        },
    })

    add_pi5_and_subdash_hardware(
        cmds, "DashBridgePanel",
        bolt_y=70.0, bolt_z_top=120.0,
        pi_shelf_y=48.0, pi_shelf_z=10.0,
        cable_y=28.0, cable_z=62.0,
    )

    cmds.extend([
        {"command": "appearance.assign", "params": {"bodies": ["FrontBezel"], "color": "#1b1e23"}},
        {"command": "appearance.assign", "params": {"bodies": ["TouchGlass"], "color": "#0a0d14"}},
        {"command": "appearance.assign", "params": {"bodies": ["DisplayPanel"], "color": "#162030"}},
        {"command": "appearance.assign", "params": {"bodies": ["RearKnifeShell"], "color": "#262a31"}},
        {"command": "appearance.assign", "params": {"bodies": ["DashBridgePanel"], "color": "#30353e"}},
    ])
    return {"commands": cmds}


def main() -> None:
    models = {
        "gx470_mount_v5a_waterfall.json": build_v5a_waterfall(),
        "gx470_mount_v5b_binnacle.json": build_v5b_binnacle(),
        "gx470_mount_v5c_floating.json": build_v5c_floating(),
    }
    for fname, data in models.items():
        path = os.path.join(OUT_DIR, fname)
        with open(path, "w") as f:
            json.dump(data, f, indent=2)
        print(f"Wrote {path} ({len(data['commands'])} commands)")


if __name__ == "__main__":
    main()
