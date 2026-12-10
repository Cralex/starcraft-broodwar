//! Player commands as the game receives them (1.16.1 dispatch 0x4865d0): right-click
//! (0x4c2370), targeted orders (0x4c2320), stop, hold position, return cargo, train and
//! build. `sel` is the issuing player's selection (a 0x6284e8 row), walked like 0x49a850.

use super::list::NIL;
use super::{Data, State};
use crate::todo_port;

/// Group move target (0x1c bytes, built by 0x49a8c0 and read by 0x49a500).
#[derive(Clone, Copy, Debug, Default)]
pub struct GroupTarget {
    /// +0x0: the clicked point.
    pub target: (i16, i16),
    /// +0x4: the unit's own destination (0x49a500 output).
    pub result: (i16, i16),
    /// +0x8 / +0xc: base point for air and for ground units (ground may be moved to a
    /// walkable spot).
    pub air: (i16, i16),
    pub ground: (i16, i16),
    /// +0x10: formation offset (base minus group centre).
    pub offset: (i16, i16),
    /// +0x14: summed unit box areas, +0x18: sqrt(2 * area).
    pub area: i32,
    pub radius: u16,
    /// +0x1a: 1/2 keep x/y offsets, 4 target inside the group, 8 has ground units.
    pub flags: u8,
}

/// 0x49ab00 ignores these orders (they arrive through other commands).
fn targeted_ignored(order: u8) -> bool {
    matches!(order, 0 | 0xf | 0x14 | 0x19 | 0x1d..=0x21 | 0x24 | 0x2e | 0x47..=0x49 | 0x50..=0x53 | 0x55..=0x59 | 0x9b)
}

/// 0x47b2e0: unit types with a rally point.
pub fn has_rally(t: u16) -> bool {
    matches!(t, 0x6a | 0x6f | 0x71 | 0x72 | 0x82 | 0x83 | 0x84 | 0x85 | 0x9a | 0xa0 | 0xa7 | 0x9b)
}

impl State {
    /// 0x4020f0: clamp point `p` into the map.
    pub(super) fn clamp_point_to_map(&self, p: &mut (i16, i16)) {
        let (mw, mh) = (self.map_px.0 as i16, self.map_px.1 as i16);
        p.0 = p.0.clamp(0, mw - 1);
        p.1 = p.1.clamp(0, mh - 1);
    }

    /// 0x466910: clear the rally unit and set the rally position.
    fn clear_rally(&mut self, u: u32, p: (i16, i16)) {
        let un = &mut self.units[u as usize];
        un.rally_unit = NIL;
        un.rally_pos = p;
    }

    /// 0x466b40: rally to unit `t` (itself when NIL) and its position.
    fn rally_to_unit(&mut self, u: u32, t: u32) {
        let r = if t != NIL { t } else { u };
        let rp = self.unit_sprite_pos(r);
        let un = &mut self.units[u as usize];
        un.rally_unit = r;
        un.rally_pos = rp;
    }

    /// 0x49a850: live units of a selection (dying units are skipped).
    pub fn live_selection(&self, sel: &[u32]) -> Vec<u32> {
        sel.iter()
            .copied()
            .take(12)
            .take_while(|&u| u != NIL)
            .filter(|&u| {
                let un = &self.units[u as usize];
                un.sprite != NIL && (un.order != 0 || un.order_state != 1)
            })
            .collect()
    }

    /// 0x4754f0: give `u` an order from a command, queued (shift) when the order allows.
    /// `kind`: 0 no target, 1 unit target, 2 position + unit type, 3 position.
    #[allow(clippy::too_many_arguments)]
    pub fn command_order(&mut self, d: &Data, u: u32, kind: u8, queued: bool, order: u8, target: u32, unit_type: u16, pos: (i16, i16)) {
        let cur = self.units[u as usize].order;
        if queued && d.dat.orders.queueable[order as usize] != 0 && !matches!(cur, 2 | 3 | 0x17 | 0x5d | 0x98 | 0xaf) {
            if self.units[u as usize].order_queue_count >= 8 || self.order_count >= 0x708 {
                // 0x48cf00: "Unit's waypoint list is full."
                self.local_error_line(self.units[u as usize].player, 0x367);
                return;
            }
            self.command_queue_order(d, u, kind, order, target, unit_type, pos);
            return;
        }
        self.command_order_now(d, u, kind, order, target, unit_type, pos);
    }

    /// 0x4756e0: `command_order` kind 1 with the unit target `target` (the position globals
    /// 0x6d5c20 / 0x6d5c24 it passes are never written, and kind 1 ignores them).
    pub fn command_order_target(&mut self, d: &Data, u: u32, queued: bool, order: u8, target: u32) {
        self.command_order(d, u, 1, queued, order, target, 0xe4, (0, 0));
    }

    /// 0x4756b0: `command_order` kind 2 at `pos` with `unit_type`.
    pub fn command_order_pos(&mut self, d: &Data, u: u32, queued: bool, order: u8, unit_type: u16, pos: (i16, i16)) {
        self.command_order(d, u, 2, queued, order, NIL, unit_type, pos);
    }

    /// 0x474b90: queue a command's order (`kind` as in 0x4754f0).
    #[allow(clippy::too_many_arguments)]
    fn command_queue_order(&mut self, d: &Data, u: u32, kind: u8, order: u8, target: u32, unit_type: u16, pos: (i16, i16)) {
        match kind {
            0 => {
                self.order_queue_append(d, u, order, 0xe4, (0, 0), NIL);
            }
            1 => self.order_queue_append_target(d, u, order, target),
            2 => {
                self.order_queue_append(d, u, order, unit_type, pos, NIL);
            }
            _ => self.order_queue_append_at(d, u, order, pos),
        }
    }

    /// 0x475470: issue a command's order now.
    #[allow(clippy::too_many_arguments)]
    fn command_order_now(&mut self, d: &Data, u: u32, kind: u8, order: u8, target: u32, unit_type: u16, pos: (i16, i16)) {
        match kind {
            0 => self.order_now(d, u, order),
            1 => self.order_with_target(d, u, order, target),
            2 => self.order_pos_type(d, u, order, unit_type, pos.0, pos.1),
            _ => self.order_issue_now(d, u, order, pos, NIL, 0xe4),
        }
    }

    /// 0x49c9a0: region at a pixel (split tiles report their first region).
    fn region_rgn1(&self, x: i16, y: i16) -> u16 {
        let v = self.sai.tiles[((y as i32 / 32) * 256 + x as i32 / 32) as usize];
        if v > 0x1fff { self.sai.splits[v as usize - 0x2000].rgn1 } else { v }
    }

    /// 0x49a270: region `r` is `base` or one of its walkable neighbors.
    fn region_near(&self, r: u16, base: u16) -> bool {
        if r == base {
            return true;
        }
        let n = self.sai.regions[base as usize].walkable_neighbors as usize;
        (0..n).any(|i| self.sai.neighbor(base as usize, i) == r)
    }

    /// 0x42d740: a `w` x `h` box centred on `p` fits the map and terrain.
    fn square_fits(&mut self, d: &Data, p: (i16, i16), w: i32, h: i32) -> bool {
        let l = (p.0 as i32 - w / 2) as i16;
        let t = (p.1 as i32 - h / 2) as i16;
        if l < 0 || l as i32 + w >= self.map_px.0 as i32 || t < 0 || t as i32 + h >= self.map_px.1 as i32 {
            return false;
        }
        if !self.point_walkable(d, p.0, p.1) {
            return false;
        }
        let Some(mut c) = self.sai.contours.take() else { return false };
        let (l, u) = (((w - 1) / 2) as i16, ((h - 1) / 2) as i16);
        let (r, dn) = ((w - w / 2 - 1) as i16, (h - h / 2 - 1) as i16);
        c.dims_a = [u, r.wrapping_neg(), dn.wrapping_neg(), l];
        c.dims_b = [u.wrapping_add(1), (-1i16).wrapping_sub(r), (-1i16).wrapping_sub(dn), l.wrapping_add(1)];
        let ok = super::collide::point_clear(&c, p.0, p.1);
        self.sai.contours = Some(c);
        ok
    }

    /// 0x42f650: the region a ground path from `from` toward `to` ends in.
    fn reachable_region(&mut self, from: (i16, i16), to: (i16, i16)) -> u16 {
        let r1 = super::path::region_at(&self.sai, from.0 as i32, from.1 as i32);
        let r2 = super::path::region_at(&self.sai, to.0 as i32, to.1 as i32);
        if r1 == r2 {
            return r2;
        }
        let mut ctx = super::path::PathCtx { unit: NIL, start: from, target: to, goal: to, start_region: r1, target_region: r2, ..Default::default() };
        let mut sai = std::mem::replace(&mut self.sai, super::sai::Sai::empty());
        let ok = super::path::find_region_path(&mut sai, &mut ctx);
        self.sai = sai;
        if !ok {
            return r2;
        }
        ctx.regions[ctx.region_count as usize - 1]
    }

    /// 0x4e4380: move `p` to the nearest open spot for a box of `dims` (left, up, right,
    /// down) in the region reachable from `from`.
    fn nearest_open_spot(&mut self, d: &Data, p: &mut (i16, i16), dims: [i16; 4], from: (i16, i16)) {
        let walkable = self.point_walkable(d, p.0, p.1);
        let [l, u, r, dn] = dims;
        if let Some(c) = self.sai.contours.as_mut() {
            c.dims_a = [u, r.wrapping_neg(), dn.wrapping_neg(), l];
            c.dims_b = [u.wrapping_add(1), (-1i16).wrapping_sub(r), (-1i16).wrapping_sub(dn), l.wrapping_add(1)];
        }
        let mut region = 0;
        let same = walkable && {
            region = self.region_rgn1(p.0, p.1);
            let fr = self.region_rgn1(from.0, from.1);
            self.sai.regions[region as usize].group == self.sai.regions[fr as usize].group
        };
        if !same {
            region = self.reachable_region(from, *p);
        }
        let (mw, mh) = self.map_px;
        *p = super::short_path::closest_tile_in_region(&self.sai, mw, mh, *p, region);
        super::short_path::open_spot(&self.sai, mw, mh, [l.wrapping_neg(), u.wrapping_neg(), r, dn], p);
    }

    /// 0x49a8c0: shared destination data for a group order at `t.target`.
    pub fn group_target(&mut self, d: &Data, sel: &[u32], t: &mut GroupTarget, adjust_ground: bool) {
        t.flags = 0;
        t.area = 0;
        t.radius = 0;
        t.air = t.target;
        t.ground = t.target;
        let units = self.live_selection(sel);
        let (mut minx, mut maxx, mut miny, mut maxy) = (i32::MAX, 0i32, i32::MAX, 0i32);
        let (mut sx, mut sy, mut n, mut ground) = (0u32, 0u32, 0u32, false);
        for &u in &units {
            if self.units[u as usize].pathing_flags & 1 != 0 {
                ground = true;
            }
            let (x, y) = self.unit_sprite_pos(u);
            let (x, y) = (x as i32, y as i32);
            sx = sx.wrapping_add(x as u32);
            sy = sy.wrapping_add(y as u32);
            n += 1;
            minx = minx.min(x);
            maxx = maxx.max(x);
            miny = miny.min(y);
            maxy = maxy.max(y);
            let v = d.dat.units.dimensions[self.units[u as usize].unit_type as usize];
            let [l, up, r, dn] = [v as u16, (v >> 16) as u16, (v >> 32) as u16, (v >> 48) as u16];
            let h = dn.wrapping_add(up).wrapping_add(1) as i16 as i32;
            let w = r.wrapping_add(l).wrapping_add(1) as i16 as i32;
            t.area = t.area.wrapping_add(h * w);
        }
        if n == 0 {
            return;
        }
        // fild / fadd / fsqrt, then __ftol (truncates).
        let radius = ((t.area as f64) * 2.0).sqrt() as i64 as u16;
        t.radius = radius;
        if ground && adjust_ground {
            let centre = ((sx / n) as i16, (sy / n) as i16);
            if n == 1 {
                self.fit_unit_ground(d, units[0], &mut t.ground);
            } else {
                self.fit_group_ground(d, radius as i32, centre, &mut t.ground);
            }
            self.clamp_point_to_map(&mut t.ground);
        }
        if n < 2 {
            return;
        }
        let (tx, ty) = (t.target.0 as i32, t.target.1 as i32);
        if tx <= maxx && tx >= minx && ty <= maxy && ty >= miny {
            t.flags = 4;
            t.offset = (0, 0);
            return;
        }
        let limit = if ground {
            t.flags |= 8;
            0xc0
        } else {
            0x100
        };
        if maxx - minx > limit || maxy - miny > limit {
            return;
        }
        t.offset = (t.air.0.wrapping_sub((sx / n) as i16), t.air.1.wrapping_sub((sy / n) as i16));
        t.flags |= 3;
    }

    /// 0x49a500: `u`'s own destination in a group order.
    pub fn unit_group_destination(&mut self, d: &Data, u: u32, t: &GroupTarget) -> (i16, i16) {
        let ground = self.units[u as usize].pathing_flags & 1 != 0;
        let base = if ground { t.ground } else { t.air };
        let up = self.unit_sprite_pos(u);
        let mut res = t.target;
        if t.flags & 4 != 0 {
            let clamp = |p: i16, b: i16| -> i16 {
                let (p, b) = (p as i32, b as i32);
                (if p < b { p.max(b - 0x20) } else { p.min(b + 0x20) }) as i16
            };
            res = (clamp(up.0, base.0), clamp(up.1, base.1));
        } else {
            if t.flags & 1 != 0 {
                res.0 = up.0.wrapping_add(t.offset.0);
            }
            if t.flags & 2 != 0 {
                res.1 = up.1.wrapping_add(t.offset.1);
            }
        }
        let ut = self.units[u as usize].unit_type;
        self.clamp_unit_pos(d, ut, &mut res);
        if !ground {
            return res;
        }
        let base_region = super::path::region_at(&self.sai, base.0 as i32, base.1 as i32);
        let ok = |st: &mut State, p: (i16, i16)| {
            st.terrain_fits(d, ut, p.0, p.1) && {
                let r = super::path::region_at(&st.sai, p.0 as i32, p.1 as i32);
                st.region_near(r, base_region)
            }
        };
        if ok(self, res) {
            return res;
        }
        let mut dist = super::path::approx_distance(res.0 as i32, base.0 as i32, res.1 as i32, base.1 as i32) as i32;
        if dist == 0 {
            dist = 1;
        }
        let mut step = dist / 4;
        if step < 2 {
            step = dist;
        }
        step = step.min(0x10);
        let mut k = step;
        while k <= dist {
            let p = (
                (((base.0 as i32 - res.0 as i32) * k) / dist) as i16 + res.0,
                (((base.1 as i32 - res.1 as i32) * k) / dist) as i16 + res.1,
            );
            if ok(self, p) {
                return p;
            }
            k += step;
        }
        base
    }

    /// 0x4e6e00: transport `tr` has room for `u`.
    fn transport_has_room(&self, d: &Data, tr: u32, u: u32) -> bool {
        let t = &self.units[tr as usize];
        let un = &self.units[u as usize];
        if t.status & 1 == 0 || self.disabled(tr) || un.status & 0x10 != 0 || un.player != t.player {
            return false;
        }
        if d.dat.units.flags[t.unit_type as usize] & 1 != 0 && (self.race_of(d, u) != 1 || d.dat.units.space_required[un.unit_type as usize] > 1) {
            return false;
        }
        let space = d.dat.units.space_provided[t.unit_type as usize] as u32;
        let used: u32 = (0..space as usize)
            .filter_map(|i| self.loaded_unit(tr, i))
            .map(|c| d.dat.units.space_required[self.units[c as usize].unit_type as usize] as u32)
            .sum();
        d.dat.units.space_required[un.unit_type as usize] as u32 <= space.wrapping_sub(used)
    }

    /// 0x47b150: race of `u` (0 zerg, 1 terran, 2 protoss, 4 other).
    pub(super) fn race_of(&self, d: &Data, u: u32) -> u8 {
        let g = d.dat.units.staredit_group_flags[self.units[u as usize].unit_type as usize];
        if g & 1 != 0 {
            0
        } else if g & 4 != 0 {
            2
        } else if g & 2 != 0 {
            1
        } else {
            4
        }
    }

    /// 0x4557c0: worker right-click on `t` (0xbd: not a harvest target).
    fn harvest_click(&self, d: &Data, u: u32, t: u32) -> u8 {
        let tt = self.units[t as usize].unit_type;
        if d.dat.units.flags[tt as usize] & 0x800 != 0 {
            return 6;
        }
        let rt = self.units[u as usize].resource_type;
        let powerup = rt != 0 && rt & 3 == 0;
        if (0xb0..=0xb2).contains(&tt) {
            return if powerup { 6 } else { 0x55 };
        }
        if self.is_refinery_of(t, u) || tt == 0xbc {
            return if powerup { 6 } else { 0x51 };
        }
        if self.is_drop_off(d, t) && self.units[t as usize].player == self.units[u as usize].player {
            if rt & 2 != 0 {
                return 0x5a;
            }
            if rt & 1 != 0 {
                return 0x54;
            }
        }
        0xbd
    }

    /// 0x455900: right-click of an ordinary unit.
    fn rc_normal(&self, d: &Data, u: u32, t: u32, ty: u16) -> u8 {
        if self.units[u as usize].status & 2 != 0 {
            return 0x17;
        }
        if t == NIL {
            return if ty == 0xe4 { 6 } else { 0x85 };
        }
        let tt = self.units[t as usize].unit_type;
        if (0xc2..=0xc7).contains(&tt) || d.dat.units.flags[tt as usize] & 0x800 != 0 {
            return 6;
        }
        if self.is_enemy(u, t) {
            return 8;
        }
        if self.can_carry(d, t) && self.transport_has_room(d, t, u) {
            return 0x5c;
        }
        if self.units[t as usize].status & 0x10 != 0 { 6 } else { 0x31 }
    }

    /// 0x455e00: right-click of move-only units and buildings with a rally point.
    fn rc_move(&self, d: &Data, u: u32, t: u32, ty: u16) -> u8 {
        let un = &self.units[u as usize];
        if un.status & 2 != 0 {
            return if has_rally(un.unit_type) { if t != NIL { 0x27 } else { 0x28 } } else { 0x17 };
        }
        if t == NIL {
            if (un.unit_type == 0x2d || un.unit_type == 0x31) && ty != 0xe4 {
                return 0x85;
            }
            return 6;
        }
        // 0x474d90 (order 0x5e): an own unit that fits.
        if self.can_carry(d, u) && self.units[t as usize].player == un.player && self.can_load(d, u, t) {
            return 0x5e;
        }
        if self.can_carry(d, t) && self.transport_has_room(d, t, u) {
            return 0x5c;
        }
        let ts = self.units[t as usize].status;
        if ts & 0x10 != 0 {
            return 6;
        }
        // 0x491e80(0xc): a queen right-clicking an infestable command center infests it.
        if (un.unit_type == 0x2d || un.unit_type == 0x31) && ts & 0x400_0000 == 0 && self.tech_target_error(d, t, 0xc, un.player) == 0 {
            return 0x1b;
        }
        if un.unit_type == 0x22 { 0xb1 } else { 0x31 }
    }

    /// 0x455890: right-click of units that can't move (attack or idle).
    fn rc_no_move(&self, d: &Data, u: u32, t: u32) -> u8 {
        let idle = d.dat.units.ai_return_to_idle[self.units[u as usize].unit_type as usize];
        if t == NIL {
            return idle;
        }
        let tt = self.units[t as usize].unit_type;
        if (0xc2..=0xc7).contains(&tt) || d.dat.units.flags[tt as usize] & 0x800 != 0 {
            return idle;
        }
        if self.is_enemy(u, t) { 8 } else { idle }
    }

    /// 0x455cc0: SCV right-click (harvest, repair, resume construction).
    fn rc_scv(&self, d: &Data, u: u32, t: u32, ty: u16) -> u8 {
        if t == NIL {
            return self.rc_normal(d, u, t, ty);
        }
        let h = self.harvest_click(d, u, t);
        if h != 0xbd {
            return h;
        }
        let tu = &self.units[t as usize];
        let un = &self.units[u as usize];
        if tu.status & 2 == 0 || tu.status & 1 != 0 {
            if self.alliances[un.player as usize][tu.player as usize] != 0 {
                if d.dat.units.flags[tu.unit_type as usize] & 1 == 0 && self.can_carry(d, t) && self.transport_has_room(d, t, u) {
                    return 0x5c;
                }
                // 0x474d90(0x22): mechanical terran unit below full hp.
                let max = d.dat.units.hit_points[tu.unit_type as usize] as i32;
                if self.race_of(d, t) == 1 && d.dat.units.flags[tu.unit_type as usize] & 0x4000_0000 != 0 && tu.status & 1 != 0 && tu.hp < max {
                    return 0x22;
                }
                if self.can_carry(d, t) && self.transport_has_room(d, t, u) {
                    return 0x5c;
                }
            }
        } else if tu.player == un.player
            && self.race_of(d, t) == self.race_of(d, u)
            && d.dat.units.flags[tu.unit_type as usize] & 2 == 0
            && (tu.connected_unit == NIL || self.units[tu.connected_unit as usize].order_target_unit != t)
        {
            return 0x21;
        }
        self.rc_normal(d, u, t, ty)
    }

    /// 0x455a00: whether the right-click on `target` (NIL: none) is accepted for the
    /// selection `sel` (`active` = 0x597248, the status unit). A refusal plays the
    /// last refusing unit's race buzz (sfx 0x8a + race) and shows its stat_txt line:
    /// 0x36f can't attack, 0x378 out of reach, 0x379 too close, 0x37d + race for a geyser
    /// without a refinery.
    pub fn right_click_accepted(&mut self, d: &Data, sel: &[u32], active: u32, target: u32) -> bool {
        let (mut sound, mut msg) = (None, 0u16);
        let fl = |t: u32| d.dat.units.flags[self.units[t as usize].unit_type as usize];
        let neutral = |t: u32| {
            let ty = self.units[t as usize].unit_type;
            (0xc2..=0xc7).contains(&ty) || fl(t) & 0x800 != 0
        };
        for &u in sel.iter().rev() {
            if u == NIL {
                continue;
            }
            let race = self.race_of(d, u) as u16;
            let mut action = self.right_click_action(d, u);
            if action == 4 || action == 5 {
                if target == NIL || fl(target) & 0x800 != 0 {
                    return true;
                }
                if self.units[target as usize].unit_type == 0xbc {
                    (sound, msg) = (Some(race + 1), 0x37d + race);
                    continue;
                }
                action = 1;
            }
            match action {
                0 => {}
                1 => {
                    if target == NIL || !self.is_enemy(active, target) || neutral(target) || self.can_attack(d, u, target, true) {
                        return true;
                    }
                    (sound, msg) = (Some(0x8a + race), 0x36f);
                }
                3 => {
                    if target == NIL || neutral(target) {
                        continue;
                    }
                    if !self.can_attack(d, u, target, true) {
                        (sound, msg) = (Some(0x8a + race), 0x36f);
                    } else if self.cannot_hit_now(d, u, target) {
                        (sound, msg) = (Some(0x8a + race), 0x378);
                    } else if self.target_too_close(d, u, target) {
                        (sound, msg) = (Some(0x8a + race), 0x379);
                    } else {
                        return true;
                    }
                }
                _ => return true,
            }
        }
        if let Some(s) = sound {
            self.ui_sounds.push(s);
        }
        if msg != 0 && !self.replay {
            self.shown_error = msg;
        }
        false
    }

    /// 0x455760: `u`'s right-click action (units.dat, with the burrowed-lurker,
    /// rally-building and hallucination cases).
    fn right_click_action(&self, d: &Data, u: u32) -> u8 {
        let un = &self.units[u as usize];
        let mut action = if un.unit_type == 0x67 && un.status & 0x10 != 0 {
            3
        } else {
            let a = d.dat.units.right_click_action[un.unit_type as usize];
            if a == 0 && un.status & 2 != 0 && has_rally(un.unit_type) { 2 } else { a }
        };
        if un.status & 0x4000_0000 != 0 && (action == 4 || action == 5) {
            action = 1;
        }
        action
    }

    /// 0x4f6ef0: RightClickAction: go to a right-clicked fog spot; once it is seen,
    /// act on what is really there.
    pub fn order_right_click_action(&mut self, d: &Data, u: u32) {
        let p = self.units[u as usize].order_target_pos;
        match self.units[u as usize].order_state {
            0 => {
                let ok = self.set_move_target_xy(d, u, p);
                let f = &mut self.units[u as usize].fl;
                if f.next_target_waypoint != p {
                    f.next_target_waypoint = p;
                }
                if ok {
                    self.units[u as usize].order_state = 1;
                }
            }
            1 => {
                let i = (p.1 as i32 / 32) * self.terrain.width as i32 + p.0 as i32 / 32;
                let player = self.units[u as usize].player;
                if self.terrain.tile_flags[i as usize] & (1 << (player & 0x1f)) == 0 {
                    let ty = self.units[u as usize].order_unit_type;
                    self.right_click_revealed(d, u, p, ty);
                }
            }
            _ => {}
        }
    }

    /// 0x4f6fa0: orders given on a remembered (fogged) unit (Attack2, MoveToInfest,
    /// MoveToRepair, ...): walk to the spot (movable units), and once it is seen give
    /// the real order (orders.dat "obscured order") on what is there.
    pub(super) fn order_obscured(&mut self, d: &Data, u: u32) {
        let p = self.units[u as usize].order_target_pos;
        match self.units[u as usize].order_state {
            0 => {
                if self.units[u as usize].status & 0x2_0000 != 0 {
                    let ok = self.set_move_target_xy(d, u, p);
                    let f = &mut self.units[u as usize].fl;
                    if f.next_target_waypoint != p {
                        f.next_target_waypoint = p;
                    }
                    if !ok {
                        return;
                    }
                }
                self.units[u as usize].order_state = 1;
            }
            1 => {
                let i = (p.1 as i32 / 32) * self.terrain.width as i32 + p.0 as i32 / 32;
                let player = self.units[u as usize].player;
                if self.terrain.tile_flags[i as usize] & (1 << (player & 0x1f)) != 0 {
                    return;
                }
                let ty = self.units[u as usize].order_unit_type;
                let t = self.fog_unit_at(d, p, ty);
                if t != NIL {
                    let ut = self.units[u as usize].unit_type as usize;
                    let mut o = d.dat.orders.obscured_order[self.units[u as usize].order as usize];
                    if o == 8 {
                        o = d.dat.units.ai_attack_unit[ut];
                        let sub = self.units[u as usize].subunit;
                        if sub != NIL && d.dat.units.flags[self.units[sub as usize].unit_type as usize] & 0x10 != 0 {
                            let so = d.dat.units.ai_attack_unit[self.units[sub as usize].unit_type as usize];
                            self.queue_front_target(d, sub, so, t);
                            self.order_done_or_next(d, sub);
                        }
                    }
                    self.queue_front_target(d, u, o, t);
                }
                self.order_done_or_next(d, u);
            }
            _ => {}
        }
    }

    /// 0x455f20: right-click again on the unit of type `ty` now seen at `p`.
    fn right_click_revealed(&mut self, d: &Data, u: u32, p: (i16, i16), ty: u16) {
        let action = self.right_click_action(d, u);
        let t = self.fog_unit_at(d, p, ty);
        let mut ord = self.right_click_order(d, u, action, t, 0xe4);
        if ord == 0x17 {
            self.unit_halt(d, u);
            let f = &mut self.units[u as usize].fl;
            if f.next_target_waypoint != f.move_target {
                f.next_target_waypoint = f.move_target;
            }
            if self.units[u as usize].order_queue_head != NIL {
                self.units[u as usize].order_flags |= 1;
                self.order_nothing(d, u);
            } else {
                let o = if self.units[u as usize].ai != NIL { 0x9c } else { d.dat.units.ai_return_to_idle[self.units[u as usize].unit_type as usize] };
                self.order_now(d, u, o);
            }
            return;
        }
        if ord == 8 {
            ord = d.dat.units.ai_attack_unit[self.units[u as usize].unit_type as usize];
        }
        let player = self.units[u as usize].player;
        if self.can_issue_order(d, u, ord, player).is_err() {
            return;
        }
        let rally = has_rally(self.units[u as usize].unit_type);
        match ord {
            0x27 => {
                if rally {
                    self.rally_to_unit(u, t);
                }
            }
            0x28 => {
                if rally {
                    self.clear_rally(u, p);
                }
            }
            _ => {
                if t != NIL {
                    self.queue_front_target(d, u, ord, t);
                } else {
                    self.order_queue_front(d, u, ord, p);
                }
                self.order_done_or_next(d, u);
            }
        }
    }

    /// The right-click handler table 0x5153fc, by units.dat right-click action.
    fn right_click_order(&self, d: &Data, u: u32, action: u8, t: u32, ty: u16) -> u8 {
        match action {
            1 => self.rc_normal(d, u, t, ty),
            2 => self.rc_move(d, u, t, ty),
            3 => self.rc_no_move(d, u, t),
            4 => {
                // 0x4559c0
                if t != NIL {
                    let h = self.harvest_click(d, u, t);
                    if h != 0xbd {
                        return h;
                    }
                }
                self.rc_normal(d, u, t, ty)
            }
            5 => self.rc_scv(d, u, t, ty),
            _ => 0x17,
        }
    }

    /// 0x487fd0: the unit of type `t` whose placement box holds `p` (a right-click on
    /// what the player remembers under the fog), searched within 0x60 pixels.
    fn fog_unit_at(&mut self, d: &Data, p: (i16, i16), t: u16) -> u32 {
        let b = [p.0.wrapping_sub(0x60), p.1.wrapping_sub(0x60), p.0.wrapping_add(0x60), p.1.wrapping_add(0x60)];
        let mut search = std::mem::replace(&mut self.search, super::collide::UnitSearch::empty());
        let start = search.units_in_finder_box(self, b);
        let found = search.results(start);
        search.pop();
        self.search = search;
        // 0x487a90
        let hit = found.into_iter().find(|&c| {
            let un = &self.units[c as usize];
            if un.unit_type != t {
                return false;
            }
            let (w, h) = super::build::placement(d, t);
            let s = &self.sprites[un.sprite as usize];
            ((w / 2 + s.x as i32 - p.0 as i32) as u32) < w as u32 && ((h / 2 + s.y as i32 - p.1 as i32) as u32) < h as u32
        });
        hit.unwrap_or(NIL)
    }

    /// 0x4c2370: right-click command at `pos` on unit `target` (or NIL; `unit_type` != 0xe4
    /// for a remembered fog unit); ignored outside the map, else 0x4560d0.
    #[allow(clippy::too_many_arguments)]
    pub fn command_right_click(&mut self, d: &Data, player: u8, sel: &[u32], pos: (i16, i16), target: u32, unit_type: u16, queued: bool) {
        if pos.0 as u16 >= self.map_px.0 || pos.1 as u16 >= self.map_px.1 {
            return;
        }
        self.right_click_selection(d, player, sel, pos, target, unit_type, queued);
    }

    /// 0x4560d0: right-click at `pos` for every unit of the selection: resolve a fog unit,
    /// pick each unit's right-click order and issue it (or set its rally point).
    #[allow(clippy::too_many_arguments)]
    fn right_click_selection(&mut self, d: &Data, player: u8, sel: &[u32], pos: (i16, i16), mut target: u32, mut unit_type: u16, queued: bool) {
        let mut gt = GroupTarget { target: pos, ..Default::default() };
        self.group_target(d, sel, &mut gt, true);
        if target != NIL {
            unit_type = 0xe4;
        } else if unit_type != 0xe4 {
            let i = (pos.1 as i32 / 32) * self.terrain.width as i32 + pos.0 as i32 / 32;
            if self.terrain.tile_flags[i as usize] & (1 << (player & 0x1f)) == 0 {
                target = self.fog_unit_at(d, pos, unit_type);
                unit_type = 0xe4;
            }
        }
        for u in self.live_selection(sel) {
            let action = self.right_click_action(d, u);
            let mut ord = self.right_click_order(d, u, action, target, unit_type);
            if ord == 0x17 {
                continue;
            }
            if ord == 0x27 {
                if has_rally(self.units[u as usize].unit_type) {
                    let r = if target != NIL { target } else { u };
                    let p = self.unit_sprite_pos(r);
                    let un = &mut self.units[u as usize];
                    un.rally_unit = r;
                    un.rally_pos = p;
                }
                continue;
            }
            if u == target {
                continue;
            }
            if ord == 0x28 {
                if has_rally(self.units[u as usize].unit_type) {
                    let un = &mut self.units[u as usize];
                    un.rally_unit = NIL;
                    un.rally_pos = pos;
                }
                continue;
            }
            if ord == 8 {
                let sub = self.units[u as usize].subunit;
                if sub != NIL {
                    let so = d.dat.units.ai_attack_unit[self.units[sub as usize].unit_type as usize];
                    self.command_order_target(d, sub, queued, so, target);
                }
                ord = d.dat.units.ai_attack_unit[self.units[u as usize].unit_type as usize];
            }
            if self.can_issue_order(d, u, ord, player).is_err() {
                continue;
            }
            if target != NIL {
                self.command_order_target(d, u, queued, ord, target);
            } else {
                let p = if unit_type == 0xe4 { self.unit_group_destination(d, u, &gt) } else { pos };
                self.command_order_pos(d, u, queued, ord, unit_type, p);
            }
            self.units[u as usize].order_flags |= 2;
        }
        let _ = &mut target;
    }

    /// 0x49a410: `u` takes targeted orders at all.
    fn takes_targeted(&self, d: &Data, u: u32, order: u8) -> bool {
        let un = &self.units[u as usize];
        let building = un.status & 2 != 0;
        if building && matches!(order, 0x27 | 0x28 | 0x43 | 0x5f) {
            return true;
        }
        if un.unit_type == 0x67 && un.status & 0x10 != 0 {
            return true;
        }
        let a = d.dat.units.right_click_action[un.unit_type as usize];
        a != 0 || (building && has_rally(un.unit_type))
    }

    /// 0x49a480: `u` may target itself with `order`.
    fn may_target_self(&self, d: &Data, u: u32, order: u8) -> bool {
        let un = &self.units[u as usize];
        if (un.status & 2 != 0 && (order == 0x27 || order == 0x28)) || ((un.unit_type == 0x2e || un.unit_type == 0x34) && order == 0x77) {
            return true;
        }
        order == 0x70 && self.can_carry(d, u)
    }

    /// Targeted order command (0x4c2320 -> 0x49ab00).
    #[allow(clippy::too_many_arguments)]
    pub fn command_targeted_order(&mut self, d: &Data, player: u8, sel: &[u32], pos: (i16, i16), target: u32, unit_type: u16, order: u8, queued: bool) {
        if pos.0 as u16 >= self.map_px.0 || pos.1 as u16 >= self.map_px.1 {
            return;
        }
        let mut gt = GroupTarget { target: pos, ..Default::default() };
        self.group_target(d, sel, &mut gt, d.dat.orders.can_be_obscured[order as usize] != 0);
        if targeted_ignored(order) {
            return;
        }
        for u in self.live_selection(sel) {
            let tech = d.dat.orders.tech[order as usize];
            let ok = if tech == 0x2c {
                self.can_issue_order(d, u, order, player).is_ok()
            } else {
                self.can_use_tech(d, u, tech as u16, player) == Ok(1)
            };
            if !ok || (u == target && !self.may_target_self(d, u, order)) || !self.takes_targeted(d, u, order) {
                continue;
            }
            if self.units[u as usize].order == 0x7d && order != 0 {
                continue;
            }
            let ut = self.units[u as usize].unit_type;
            let mut ord = order;
            let mut sub_ord = 0x17;
            let mut rally = true;
            if ut == 0x22 {
                if order == 0xe || order == 8 {
                    ord = 0xb1;
                    rally = false;
                }
            } else if order == 8 {
                let table = if target != NIL { &d.dat.units.ai_attack_unit } else { &d.dat.units.ai_attack_move };
                ord = table[ut as usize];
                if ord == 0x17 {
                    continue;
                }
                let sub = self.units[u as usize].subunit;
                if sub != NIL && d.dat.units.flags[self.units[sub as usize].unit_type as usize] & 0x10 != 0 {
                    sub_ord = table[self.units[sub as usize].unit_type as usize];
                }
            }
            if rally && ord == 0x27 {
                let r = if target != NIL { target } else { u };
                let p = self.unit_sprite_pos(r);
                let un = &mut self.units[u as usize];
                un.rally_unit = r;
                un.rally_pos = p;
            } else if rally && ord == 0x28 {
                let un = &mut self.units[u as usize];
                un.rally_unit = NIL;
                un.rally_pos = pos;
            } else {
                let sub = self.units[u as usize].subunit;
                if target != NIL {
                    self.command_order_target(d, u, queued, ord, target);
                    if sub_ord != 0x17 {
                        self.command_order_target(d, sub, queued, sub_ord, target);
                    }
                } else {
                    let p = if unit_type == 0xe4 { self.unit_group_destination(d, u, &gt) } else { pos };
                    self.command_order_pos(d, u, queued, ord, unit_type, p);
                    if sub_ord != 0x17 {
                        self.command_order_pos(d, sub, queued, sub_ord, unit_type, p);
                    }
                }
            }
            self.units[u as usize].order_flags |= 2;
        }
    }

    /// 0x4c2f30: Stim Packs: units that may use it (tech 0) and have more than 10 hp
    /// lose 10 hp and are stimmed for 37 (x8) frames.
    pub fn command_stim(&mut self, d: &Data, player: u8, sel: &[u32]) {
        for u in self.live_selection(sel) {
            if self.can_use_tech(d, u, 0, player) != Ok(1) || self.units[u as usize].hp <= 0xa00 {
                continue;
            }
            // 0x4dc550 (call site 0x1f): the stim sound 0x116 or 0x117 (0x48ed50, ESI = the
            // unit).
            let id = self.rng.rand_between(0x1f, 0x116, 0x117);
            self.unit_sound(id as u16, u, 0);
            self.apply_damage_pub(d, u, 0xa00, NIL, 0xff, true);
            if self.units[u as usize].stim_timer < 0x25 {
                self.units[u as usize].stim_timer = 0x25;
                self.update_speed(d, u);
            }
        }
    }

    /// Stop command (0x4c2190): the 0x46dc20 checks for order 1 (Stop).
    pub fn command_stop(&mut self, d: &Data, player: u8, sel: &[u32], queued: bool) {
        for u in self.live_selection(sel) {
            if self.can_issue_order(d, u, 1, player).is_ok() {
                self.command_order(d, u, 1, queued, 1, NIL, 0xe4, (0, 0));
            }
        }
    }

    /// 0x4c1430 / 0x4c1240 / 0x4c1050: every selected unit that may take `order`
    /// takes it now.
    fn command_order_now_sel(&mut self, d: &Data, player: u8, sel: &[u32], order: u8) {
        for u in self.live_selection(sel) {
            if self.can_issue_order(d, u, order, player).is_ok() {
                self.order_now(d, u, order);
            }
        }
    }

    /// 0x4bfcd0: cancel nuke: selected ghosts (anyone's) let go of their nuke.
    fn command_cancel_nuke(&mut self, sel: &[u32]) {
        for u in self.live_selection(sel) {
            let n = self.units[u as usize].connected_unit;
            if super::unit::is_ghost(self.units[u as usize].unit_type) && n != NIL && self.units[n as usize].unit_type == 0xe {
                self.units[u as usize].connected_unit = NIL;
                self.units[n as usize].connected_unit = NIL;
            }
        }
    }

    /// 0x4e4520: a lone unit's ground target moves to the nearest spot its type fits
    /// (0x42d810, 0x4e4380 from the unit).
    fn fit_unit_ground(&mut self, d: &Data, u: u32, g: &mut (i16, i16)) {
        let ut = self.units[u as usize].unit_type;
        if !self.terrain_fits(d, ut, g.0, g.1) {
            let v = d.dat.units.dimensions[ut as usize];
            let dims = [v as i16, (v >> 16) as i16, (v >> 32) as i16, (v >> 48) as i16];
            let from = self.unit_sprite_pos(u);
            self.nearest_open_spot(d, g, dims, from);
        }
    }

    /// 0x4e44b0: a group's ground target moves to the nearest spot an `r` x `r` square
    /// fits (0x42d740, 0x4e4380 from the group's centre).
    fn fit_group_ground(&mut self, d: &Data, r: i32, centre: (i16, i16), g: &mut (i16, i16)) {
        if !self.square_fits(d, *g, r, r) {
            let (h1, h2) = ((r / 2) as i16, (r - r / 2) as i16);
            self.nearest_open_spot(d, g, [h1, h1, h2, h2], centre);
        }
    }

    /// 0x4e66e0: building `u` cancels the unit it is building, if still incomplete.
    fn cancel_current_build(&mut self, d: &Data, u: u32) {
        let a = self.units[u as usize].current_build_unit;
        if a != NIL && self.units[a as usize].status & 1 == 0 {
            self.cancel_unit(d, a);
        }
    }

    /// 0x4bff30: cancel addon: the one selected building stops the addon it is building.
    fn command_cancel_addon(&mut self, d: &Data, player: u8, sel: &[u32]) {
        let [u] = self.live_selection(sel)[..] else { return };
        let un = &self.units[u as usize];
        let a = un.current_build_unit;
        if un.secondary_order == 0x25 && un.status & 2 != 0 && a != NIL && self.units[a as usize].status & 1 == 0 && un.status & 1 != 0 && un.player == player {
            self.cancel_current_build(d, u);
            // 0x4c36c0: UI refresh.
        }
    }

    /// Hold position command (0x4c20c0).
    pub fn command_hold(&mut self, d: &Data, player: u8, sel: &[u32], queued: bool) {
        for u in self.live_selection(sel) {
            let order = match self.units[u as usize].unit_type {
                0x48 | 0x52 => 0x39,
                0x53 | 0x51 => 0x3e,
                0x2d | 0x31 => 0x6c,
                0x2f | 0x32 => 0x88,
                0x22 => 0xb2,
                _ => 0x6b,
            };
            if self.can_issue_order(d, u, order, player).is_ok() {
                self.command_order(d, u, 1, queued, order, NIL, 0xe4, (0, 0));
            }
        }
    }

    /// Return cargo command (0x4c2040).
    pub fn command_return_cargo(&mut self, d: &Data, player: u8, sel: &[u32], queued: bool) {
        for u in self.live_selection(sel) {
            let rt = self.units[u as usize].resource_type;
            let order = if rt & 2 != 0 {
                0x5a
            } else if rt & 1 != 0 {
                0x54
            } else {
                continue;
            };
            if self.can_issue_order(d, u, order, player).is_ok() {
                self.command_order(d, u, 1, queued, order, NIL, 0xe4, (0, 0));
            }
        }
    }

    /// Train command (0x4c1c20): only with exactly one unit selected.
    pub fn command_train_sel(&mut self, d: &Data, player: u8, sel: &[u32], t: u16) {
        let units = self.live_selection(sel);
        let [u] = units[..] else { return };
        if t < 0x6a && self.can_make_unit(d, u, t, player) == Ok(1) {
            self.command_train(d, u, t);
            // 0x4c36c0: UI refresh.
        }
    }

    /// 0x48dbd0: the selected builder `u` may be given placement `order` for type `t`
    /// (0x48dda0 is a thin wrapper).
    fn placement_ok(&self, d: &Data, u: u32, order: u8, t: u16, player: u8) -> bool {
        let ok = match order {
            0x19 | 0x1e | 0x1f | 0x20 | 0x24 => self.can_make_unit(d, u, t, player) == Ok(1),
            // Landing, a nydus exit, and (in the first 600 seconds) PlaceCOP: the unit's
            // own type.
            0x47 | 0x2e => self.units[u as usize].unit_type == t,
            0x9b => self.trig.elapsed <= 600 && self.units[u as usize].unit_type == t,
            _ => false,
        };
        ok && self.can_issue_order(d, u, order, player).is_ok()
    }

    /// 0x48e190: give the placement order; addons (flag 2) place by the building's spot
    /// (0x48e0a0), the rest by 0x48e010.
    fn place_building(&mut self, d: &Data, u: u32, order: u8, tx: i16, ty: i16, t: u16) {
        if d.dat.units.flags[t as usize] & 2 != 0 {
            self.command_build_addon(d, u, order, tx, ty, t);
        } else {
            self.command_build(d, u, order, tx, ty, t);
        }
        // 0x68c1b0 / 0x68ac74 / 0x68c1f8 = 1, 0x68c1e8 / 0x68c1ec = 0: UI redraw flags.
    }

    /// Build command (0x4c23c0): one selected worker builds `t` at tile (tx, ty).
    #[allow(clippy::too_many_arguments)]
    pub fn command_build_sel(&mut self, d: &Data, player: u8, sel: &[u32], order: u8, tx: i16, ty: i16, t: u16) {
        let units = self.live_selection(sel);
        let [u] = units[..] else { return };
        if tx as u16 >= self.terrain.width || ty as u16 >= self.terrain.height {
            return;
        }
        if self.placement_ok(d, u, order, t, player) {
            self.place_building(d, u, order, tx, ty, t);
        }
    }
}

impl State {
    /// 0x474d90: `target` suits `order` given by `u` (Err holds the stat_txt message).
    /// 0x4688e0: mineral field or geyser (inline here).
    pub(super) fn order_target_valid(&self, d: &Data, u: u32, order: u8, target: u32) -> Result<(), u16> {
        let un = &self.units[u as usize];
        match order {
            0x22 => {
                if target == NIL || self.race_of(d, target) != 1 {
                    return Err(0x374);
                }
                let t = &self.units[target as usize];
                let max = d.dat.units.hit_points[t.unit_type as usize] as i32;
                if d.dat.units.flags[t.unit_type as usize] & 0x4000_0000 == 0 || t.status & 1 == 0 || t.hp >= max {
                    return Err(0x373);
                }
                Ok(())
            }
            0x4f => {
                if target == NIL {
                    return Ok(());
                }
                let t = &self.units[target as usize];
                let err = 0x37d + self.race_of(d, target) as u16;
                if t.unit_type == 0xbc {
                    return Err(err);
                }
                // 0x4688e0: mineral fields and geysers.
                if matches!(t.unit_type, 0xb0..=0xb2 | 0xbc) {
                    return Ok(());
                }
                if d.dat.units.flags[t.unit_type as usize] & 0x2000 == 0 {
                    return Err(0x37c);
                }
                if un.player == t.player { Ok(()) } else { Err(0x380) }
            }
            0x5e => {
                if target == NIL || un.player != self.units[target as usize].player {
                    return Err(0x37a);
                }
                if self.transport_has_room(d, u, target) {
                    return Ok(());
                }
                let need = d.dat.units.space_required[self.units[target as usize].unit_type as usize];
                Err(if need <= d.dat.units.space_provided[un.unit_type as usize] { 0x37b } else { 0x37a })
            }
            0xb1 => {
                if target == NIL {
                    return Ok(());
                }
                if self.can_use_tech(d, u, 0x22, un.player).is_err() {
                    return Err(0);
                }
                let t = &self.units[target as usize];
                let max = d.dat.units.hit_points[t.unit_type as usize] as i32;
                if t.status & 6 != 0 || d.dat.units.flags[t.unit_type as usize] & 0x1_0000 == 0 || t.hp >= max {
                    return Err(0x52d);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// 0x474500: `ty` is the refinery of unit type `t`'s race.
    fn own_race_refinery(d: &Data, t: u16, ty: u16) -> bool {
        let g = d.dat.units.staredit_group_flags[t as usize];
        if g & 1 != 0 {
            ty == 0x95
        } else if g & 4 != 0 {
            ty == 0x9d
        } else {
            g & 2 != 0 && ty == 0x6e
        }
    }

    /// 0x4746d0: a remembered fog unit of type `ty` suits `order`.
    fn fog_target_valid(&self, d: &Data, u: u32, order: u8, ty: u16) -> Result<(), u16> {
        match order {
            0x23 if !(0x6a..=0x7f).contains(&ty) => Err(0x374),
            0x50 => {
                let err = 0x37d + self.race_of(d, u) as u16;
                if ty == 0xbc {
                    return Err(err);
                }
                if !matches!(ty, 0xb0..=0xb2) && !Self::own_race_refinery(d, self.units[u as usize].unit_type, ty) {
                    return Err(0x37c);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// 0x492020: tech `tech` may be cast by `u` on unit `t` or a remembered fog unit
    /// of type `ty` (0xe4: none), or at `p`; Err holds the message.
    fn spell_target_check(&self, d: &Data, u: u32, tech: u8, t: u32, ty: u16, p: (i16, i16)) -> Result<(), u16> {
        match tech {
            2 | 4 | 0xe | 0xf | 0x11 | 0x13 | 0x15 | 0x16 | 0x19 | 0x1f => return Ok(()),
            3 => {
                let i = (p.1 as i32 / 32) * self.terrain.width as i32 + p.0 as i32 / 32;
                return if self.terrain.tile_flags[i as usize] & 0x41_0000 != 0 { Ok(()) } else { Err(0x386) };
            }
            _ => {}
        }
        let checked_type = if t == NIL {
            if ty == 0xe4 {
                return Err(0x36e);
            }
            true
        } else {
            self.units[t as usize].status & 0x400_0000 != 0
        };
        if checked_type && (ty > 0xe3 || d.dat.units.flags[ty as usize] & 0x2000_0000 != 0) {
            return Err(0x36c);
        }
        let e = if ty == 0xe4 {
            self.tech_target_error(d, t, tech, self.units[u as usize].player)
        } else {
            fog_target_error(tech, ty)
        };
        if e == 0 { Ok(()) } else { Err(e) }
    }

    /// 0x475c80: `u` may attack a remembered fog unit of type `ty`.
    /// 0x475a90: the unit's ground weapon, else its turret's; 0x82 for an unburrowed lurker (inline here).
    fn fog_attack_ok(&self, d: &Data, u: u32, ty: u16) -> bool {
        if ty > 0xe3 || d.dat.units.flags[ty as usize] & 0x2000_0000 != 0 {
            return false;
        }
        let un = &self.units[u as usize];
        if matches!(un.unit_type, 0x53 | 0x51 | 0x48 | 0x52) {
            return true;
        }
        // 0x475a90: its ground weapon, else its turret's.
        let w = if un.unit_type == 0x67 && un.status & 0x10 == 0 {
            0x82
        } else {
            let w = d.dat.units.ground_weapon[un.unit_type as usize];
            if w == 0x82 && un.subunit != NIL {
                d.dat.units.ground_weapon[self.units[un.subunit as usize].unit_type as usize]
            } else {
                w
            }
        };
        w != 0x82
    }

    /// 0x4764d0: `t` is inside `u`'s minimum weapon range.
    pub(super) fn target_too_close(&self, d: &Data, u: u32, t: u32) -> bool {
        let sub = self.units[u as usize].subunit;
        let wu = if sub != NIL && d.dat.units.flags[self.units[sub as usize].unit_type as usize] & 0x10 != 0 { sub } else { u };
        let wt = self.units[wu as usize].unit_type as usize;
        let w = if self.units[t as usize].status & 4 != 0 {
            d.dat.units.air_weapon[wt]
        } else if wt == 0x67 && self.units[wu as usize].status & 0x10 == 0 {
            0x82
        } else {
            d.dat.units.ground_weapon[wt]
        };
        w != 0x82 && d.dat.weapons.min_range[w as usize] != 0 && self.box_distance_within(d, wu, d.dat.weapons.min_range[w as usize], t)
    }

    /// 0x46efe0: the stat_txt id shown when the targeting click is refused (`err` = the
    /// out value, None = 0xffff). An invincible target answers 900 when stasised, else
    /// 0x36c / 0x36d (its status bit 1); otherwise 0x36f if unset, replaced by the
    /// weapon's target error message unless the weapon is 0x82.
    fn target_error_msg(&self, d: &Data, target: u32, weapon: u8, err: Option<u16>) -> u16 {
        if target != NIL {
            let t = &self.units[target as usize];
            if t.status & 0x400_0000 != 0 {
                return if t.stasis_timer != 0 { 900 } else { ((t.status as u8 & 2) as u16 | 0x6d8) >> 1 };
            }
        }
        let mut out = err.unwrap_or(0x36f);
        if weapon != 0x82 {
            out = d.dat.weapons.target_error_msg[weapon as usize];
        }
        out
    }

    /// 0x46f5b0: a map click while targeting. Picks the order for what was clicked
    /// (`target` unit, a fog unit of type `ty`, or ground), checks it client side and
    /// sends the targeted-order command. Err holds the message shown instead.
    #[allow(clippy::too_many_arguments)]
    pub fn target_click(&mut self, d: &Data, sel: &[u32], modes: (u8, u8, u8), pos: (i16, i16), target: u32, mut ty: u16, queued: bool) -> Result<(), u16> {
        let order = if target != NIL { modes.1 } else if ty == 0xe4 { modes.0 } else { modes.2 };
        let o = order as usize;
        let weapon = d.dat.orders.weapon[o];
        let weapon_targeting = d.dat.orders.use_weapon_targeting[o] != 0;
        let tech = d.dat.orders.tech[o];
        let energy = if tech < 0x2c { (d.dat.techdata.energy_cost[tech as usize] as u32) << 8 } else { 0 };
        if d.dat.orders.obscured_order[o] == 0xbd {
            ty = 0xe4;
        }
        let mut err: Option<u16> = None;
        let (mut any_ok, mut has_energy, mut castable) = (false, false, false);
        for u in self.live_selection(sel) {
            if self.disabled(u) {
                continue;
            }
            if !weapon_targeting {
                if tech == 0x2c {
                    let r = if ty == 0xe4 { self.order_target_valid(d, u, order, target) } else { self.fog_target_valid(d, u, order, ty) };
                    if let Err(e) = r {
                        err = Some(e);
                    }
                } else {
                    match self.spell_target_check(d, u, tech, target, ty, pos) {
                        Ok(()) => {
                            castable = true;
                            if self.units[u as usize].energy as u32 >= energy || self.game_options & 0x800 != 0 {
                                has_energy = true;
                            }
                        }
                        Err(e) => err = Some(e),
                    }
                }
            } else if weapon == 0x82 {
                if target == NIL {
                    if self.units[u as usize].unit_type == 0x32 || self.fog_attack_ok(d, u, ty) {
                        any_ok = true;
                    }
                } else if self.right_click_kind(d, u) == 3 {
                    // An attacker that can't move: the target must be in range and not
                    // too close.
                    if self.cannot_hit_now(d, u, target) {
                        err = Some(0x378);
                    } else if self.target_too_close(d, u, target) {
                        err = Some(0x379);
                    } else {
                        any_ok |= self.can_attack_pub(d, u, target);
                    }
                } else {
                    any_ok |= self.can_attack_pub(d, u, target);
                }
            } else if self.weapon_can_target(d, weapon, target, u) || (ty < 0xe4 && d.dat.units.flags[ty as usize] & 0x2000_0000 == 0) {
                any_ok = true;
                if self.units[u as usize].energy as u32 >= energy || self.game_options & 0x800 != 0 {
                    has_energy = true;
                }
            }
        }
        if !weapon_targeting {
            if energy != 0 {
                if !castable {
                    return Err(err.unwrap_or(0x36c));
                }
                if !has_energy {
                    return Err(0);
                }
            }
        } else {
            if !any_ok || err.is_some() {
                // 0x46efe0 / 0x48ee30: error, but a plain attack is sent anyway.
                let msg = self.target_error_msg(d, target, weapon, err);
                if weapon != 0x82 {
                    return Err(msg);
                }
                // 0x48ee30 shows it before the attack goes out.
                if msg != 0 && !self.replay {
                    self.shown_error = msg;
                }
                let handle = if target != NIL { self.unit_handle(target) } else { 0 };
                self.command_targeted_packet(pos, handle, ty, order, queued);
                return Ok(());
            }
            if energy != 0 && !has_energy {
                return Err(0);
            }
        }
        if let Some(e) = err {
            return Err(e);
        }
        let handle = if target != NIL { self.unit_handle(target) } else { 0 };
        self.command_targeted_packet(pos, handle, ty, order, queued);
        Ok(())
    }

    /// 0x4c0300: send command 0x15 (x, y, target handle, type, order, queued), 11 bytes
    /// (the handle is the unit's index + 1 | its unique id << 11, 0 for no unit).
    #[allow(clippy::too_many_arguments)]
    fn command_targeted_packet(&mut self, pos: (i16, i16), handle: u32, ty: u16, order: u8, queued: bool) {
        let mut p = vec![0x15];
        p.extend_from_slice(&(pos.0 as u16).to_le_bytes());
        p.extend_from_slice(&(pos.1 as u16).to_le_bytes());
        p.extend_from_slice(&(handle as u16).to_le_bytes());
        p.extend_from_slice(&ty.to_le_bytes());
        p.push(order);
        p.push(queued as u8);
        self.send_command(&p);
    }

    /// 0x4c0380: send the right click command 0x14 (x, y, target handle, type, queued), 10
    /// bytes (`target` is the unit or NIL).
    #[allow(clippy::too_many_arguments)]
    pub fn command_right_click_packet(&mut self, pos: (i16, i16), target: u32, ty: u16, queued: bool) {
        let handle = if target != NIL { self.unit_handle(target) } else { 0 };
        let mut p = vec![0x14];
        p.extend_from_slice(&(pos.0 as u16).to_le_bytes());
        p.extend_from_slice(&(pos.1 as u16).to_le_bytes());
        p.extend_from_slice(&(handle as u16).to_le_bytes());
        p.extend_from_slice(&ty.to_le_bytes());
        p.push(queued as u8);
        self.send_command(&p);
    }

    /// 0x4c0400: send the cheat command 0x12 with the new game options (5 bytes).
    pub fn command_cheat_packet(&mut self, options: u32) {
        let mut p = vec![0x12];
        p.extend_from_slice(&options.to_le_bytes());
        self.send_command(&p);
    }

    /// 0x485bd0 (ECX = the bytes): a command joins the local turn. A full buffer (0x200,
    /// 0x57f0d8 in single player) is sent first by 0x485a40.
    pub fn send_command(&mut self, p: &[u8]) {
        if self.turn_out.len() + p.len() > 0x200 {
            crate::todo_port!("0x485a40", "the command buffer is full: send it first");
        }
        self.turn_out.extend_from_slice(p);
    }

    /// Run one command packet as the turn loop does (0x487191): with the synced RNG on.
    /// 0x4bf9c0: share vision with the players in `mask`. Outside replays only with
    /// observers or when the template allows alliances (+0xf == 1, +0x12 == 0).
    fn command_vision(&mut self, player: u8, mask: u16) {
        if !self.replay {
            for p in (0..8u8).rev() {
                if mask & (1 << p) == 0 {
                    continue;
                }
                if self.player_types[player as usize] == 9 {
                    return;
                }
                if self.player_types[p as usize] != 9 && (self.template[0xf] != 1 || self.template[0x12] != 0) {
                    return;
                }
            }
        }
        let v = &mut self.player_vision[player as usize];
        *v = (*v & 0xff00) | (mask as u32 & 0xff) | 1 << player;
    }

    /// 0x4c28a0: set `player`'s alliance with each of the 12 players (2 bits each), then
    /// 0x4c04d0: their units drop targets that are now allied.
    /// 0x4aabb0: alliances allowed: template alliances 1 and not 0x596877 (inline here, negated).
    fn command_alliance(&mut self, d: &Data, player: u8, mut v: u32) {
        if self.template[0xf] != 1 || self.template[0x12] != 0 {
            return;
        }
        for q in 0..12 {
            self.alliances[player as usize][q] = (v & 3) as u8;
            v >>= 2;
        }
        // 0x49b870: selection circle colors and the local selection (UI).
        let p = player as usize;
        let mut u = self.player_units[p];
        while u != NIL {
            let un = &self.units[u as usize];
            let t = un.order_target_unit;
            if t != NIL && d.dat.orders.use_weapon_targeting[un.order as usize] != 0 && self.alliances[p][self.units[t as usize].player as usize] != 0 {
                let mut o = self.units[t as usize].player;
                if o == 0xb {
                    o = self.sprites[self.units[t as usize].sprite as usize].owner;
                }
                if self.alliances[un.player as usize][o as usize] != 0 {
                    self.units[u as usize].order_target_unit = NIL;
                }
            }
            u = self.units[u as usize].player_next;
        }
        self.selection_circle_colors(d);
        // 0x48fdb0: the local player's alliance dialog (UI).
    }

    /// 0x4865d0 as 0x486f50 / 0x487100 call it: `player` (0x512678) is the slot whose units
    /// the command orders, `human` (0x51267c) the one who sent it (its selection `sel`, its
    /// groups); the same slot except in team games.
    pub fn execute_command(&mut self, d: &Data, player: u8, human: u8, sel: &[u32], p: &[u8]) {
        let was = self.rng.enabled;
        self.rng.enabled = true;
        self.cmd_player = Some(human);
        self.receive_command(d, player, sel, p);
        // 0x486d7a: the command goes to the replay writer.
        crate::replay_rec::record(self, player, p);
        self.cmd_player = None;
        self.rng.enabled = was;
    }

    /// 0x4b1fa0: the cheat command's new game options `new` (0x6d5a6c). Returns at once in
    /// a network game (0x57f0b4; not modelled). Changed fog bits clear the map's
    /// explored / visible bytes; 0x10 (+10000 minerals and gas), 0x40000 (+500 minerals),
    /// 0x80000 (+500 gas) and 0x8 (every upgrade up a level) are one-shot, clear
    /// themselves, and apply to the human players (type 2). A change shows network.tbl 0x41
    /// ("Cheat Enabled"), or 0x42 ("Cheat Disabled") if the value dropped, on the error line
    /// (`NETWORK_LINE`: not stat_txt, whose 0x41 is "Protoss Probe").
    // ponytail: the redraw flags at the end (0x68c1b0, 0x68ac74, ...) and the error
    // line's redraw buffer fill are not ported.
    /// 0x4c0ad0 (command 0x12) runs this when the game template allows cheats
    /// (0x596876 == 1, checked at the dispatch).
    fn command_cheat(&mut self, d: &Data, new: u32) {
        let old = self.game_options;
        let changed = new != old;
        let diff = old ^ new;
        self.game_options = new;
        if diff & 0x4000 != 0 {
            self.minimap_redraw();
        }
        if diff & 1 != 0 {
            self.clear_fog_bits();
            self.minimap_redraw();
        }
        let types = self.player_types;
        if self.game_options & 0x10 != 0 {
            self.game_options &= !0x10;
            for p in (0..12).filter(|&p| types[p] == 2) {
                self.players.minerals[p] += 10000;
                self.players.gas[p] += 10000;
            }
        }
        if self.game_options & 0x40000 != 0 {
            self.game_options &= !0x40000;
            for p in (0..12).filter(|&p| types[p] == 2) {
                self.players.minerals[p] += 500;
            }
        }
        if self.game_options & 0x80000 != 0 {
            self.game_options &= !0x80000;
            for p in (0..12).filter(|&p| types[p] == 2) {
                self.players.gas[p] += 500;
            }
        }
        if self.game_options & 8 != 0 {
            self.game_options &= !8;
            for p in (0..12).filter(|&p| types[p] == 2) {
                for up in 0..0x3d_usize {
                    if up == 0x3c || self.players.upgrade_level(p as u8, up) >= d.dat.upgrades.max_level[up] {
                        continue;
                    }
                    if up < 0x2e {
                        self.players.upgrade_sc[p][up] += 1;
                    } else if self.is_expansion {
                        self.players.upgrade_bw[p][up - 0x2e] += 1;
                    }
                    if self.player_units[p] != NIL {
                        self.apply_upgrade(d, p as u8, up as u8);
                    }
                }
            }
        }
        if changed {
            self.shown_error = crate::bw::NETWORK_LINE | if self.game_options < old { 0x42 } else { 0x41 };
        }
    }

    /// 0x4807f0: every map tile's explored / visible bytes cleared (all 16 bits with the
    /// no-fog option 1, the low byte with 0x4000).
    fn clear_fog_bits(&mut self) {
        let mask = if self.game_options & 1 != 0 {
            0xffff0000u32
        } else if self.game_options & 0x4000 != 0 {
            0xffffff00
        } else {
            return;
        };
        let n = self.terrain.width as usize * self.terrain.height as usize;
        for f in &mut self.terrain.tile_flags[..n] {
            *f &= mask;
        }
        self.minimap_redraw();
    }

    /// 0x4bfb10: command 0x08 (Restart Mission), when not multiplayer (0x57f0b4): clears the
    /// game loop flag 0x6d11ec, sets the game result 0x51ce90 = 5 (`game_restart`; the glue
    /// then starts the mission again, state 5) and, outside a replay (0x6d0f14), copies the
    /// frame counter 0x57f23c to 0x6d0f31 (`replay_frames`).
    fn command_game_flow(&mut self) {
        if !self.multiplayer {
            self.game_restart = true;
            if !self.replay {
                self.replay_frames = self.frame;
            }
        }
    }

    /// 0x4bf7a0: command 0x58, a minimap ping at map point (x, y) from `player`, shown when
    /// `player` is allied with the local player: type 0x11 for the local player's own,
    /// 0x12 for others (0x4a34c0).
    fn command_minimap_ping(&mut self, player: u8, x: u16, y: u16) {
        if (x as u32) < self.map_px.0 as u32 && (y as u32) < self.map_px.1 as u32 && self.alliances[player as usize][self.local_player as usize] != 0 {
            let t = if player != self.local_player { 0x12 } else { 0x11 };
            self.minimap_pings.push((x as i16 as i32, y as i16 as i32, t));
        }
    }

    /// 0x485e60: command 0x55, "Player %s set network for low / high / extra high
    /// latency." (network.tbl 0x44 + the level, at most 2; 0x6556e4 keeps the level, UI).
    fn command_latency(&mut self, player: u8, level: u8) {
        self.notices.push((0x44 + level.min(2) as u16, player));
    }

    /// 0x4bf7f0: command 0x0f, game speed: a value under 7 sets 0x6cdfd4 when not multiplayer
    /// (in a replay that is its playback speed).
    fn command_game_speed(&mut self, speed: u8) {
        if speed < 7 && !self.multiplayer {
            if self.replay {
                self.replay_speed = speed;
            } else {
                self.game_speed = speed;
            }
        }
    }

    /// 0x4bf820: commands 0x38 / 0x39 toggle a net-slot flag (bit 2 of 0x66fe22); no
    /// simulation state.
    fn command_net_slot_flag(&self) {}

    /// 0x4c0bc0: command 0x10, pause. Allowed when not paused and not multiplayer (the
    /// multiplayer limit 0x58d718 is not modelled); 0x488800 sets 0x6509c4, then the
    /// palette greys (0x41e930, UI) and network.tbl line 0x38 shows (0x41f1b0, 0x48d0c0).
    // ponytail: its %d is the timeouts left (0x58d718, multiplayer); the notice fills player + 1.
    fn command_pause(&mut self, player: u8) {
        if !self.trig.paused {
            self.trig.paused = true;
            self.palette_grey = true;
            self.notices.push((0x38, player));
        }
    }

    /// 0x4c0b00: command 0x11, resume. When paused: 0x488790(1) clears 0x6509c4 (the
    /// real-time timer adjust is the view's), the palette is restored (0x5994e0 ->
    /// 0x6ceb40, UI) and network.tbl line 0x39 shows.
    fn command_resume(&mut self, player: u8) {
        if self.trig.paused {
            self.trig.paused = false;
            self.palette_grey = false;
            self.notices.push((0x39, player));
        }
    }

    /// 0x4c2ef0: command 0x18, cancel the construction of the one selected unit.
    fn command_cancel_construction(&mut self, d: &Data, player: u8, sel: &[u32]) {
        if let [u] = self.live_selection(sel)[..] {
            if self.units[u as usize].player == player {
                self.cancel_unit(d, u);
            }
        }
    }

    /// 0x4c2ec0: command 0x19, cancel the morphs of the selected units owned by the player.
    fn command_cancel_morph(&mut self, d: &Data, player: u8, sel: &[u32]) {
        for u in self.live_selection(sel) {
            if self.units[u as usize].player == player {
                self.cancel_unit(d, u);
            }
        }
    }

    /// 0x4c0100: command 0x20, cancel a training queue slot (0xfe = the last one, 0xff =
    /// none). The 0x4c36c0 UI refresh is skipped.
    fn command_cancel_train(&mut self, d: &Data, player: u8, sel: &[u32], slot: u16) {
        if let [u] = self.live_selection(sel)[..] {
            let un = &self.units[u as usize];
            let t = un.unit_type;
            if !matches!(t, 0x23 | 0x2b | 0x26 | 0x83 | 0x84 | 0x8d | 0x8f) && un.status & 1 != 0 && un.player == player {
                match slot {
                    0xfe => self.cancel_last_queued(d, u),
                    0xff => {}
                    i => self.cancel_queued(d, u, i as usize),
                }
            }
        }
    }

    /// 0x4c2e90: command 0x57, leave game; only replays act on it (0x4c4d60 with -1).
    /// In a network game (own netcode, net.md phase 3d) the session makes this command the
    /// fence of a player that quit (reason 1) or dropped (6): the effect Storm's player-left
    /// callback 0x4c4d60 has in the real game, run at a frame every peer agrees on.
    fn command_leave_game(&mut self, d: &Data, player: u8, reason: u8) {
        if self.replay {
            self.leave_notice(d, None, player, reason as u32);
        } else if self.multiplayer {
            self.leave_notice(d, None, player, if reason == 6 { 0x4000_0006 } else { reason as u32 });
        }
    }

    /// 0x4c4d60: a player left or dropped. `slot` is the net slot (None: -1, the command
    /// path of a replay), `player` the leaving player; `reason` 0x40000006 is "dropped".
    /// Shows "%s has left the game." / "... dropped.", settles the player (0x48a1c0 /
    /// 0x48a180) and clears their selection.
    pub fn leave_notice(&mut self, d: &Data, slot: Option<u8>, player: u8, reason: u32) {
        let dropped = reason == 0x4000_0006;
        if !self.replay && !self.multiplayer {
            todo_port!("0x4c4d60", "net game: slot lookup 0x57eec0, name via 0x4cde70, 0x581d62, team branches");
            return;
        }
        if slot.is_some() {
            todo_port!("0x4c4d60", "replay slot >= 0: name from 0x64097b, notice only");
            return;
        }
        // The human who left (0x51267c; its own slot, 0x57ee7c, names it in a team game) and
        // the slot it played (0x57eec0): in a team game that slot is settled only once no
        // human of the team is left (0x484e90). Ours: humans sharing a slot count the same way.
        let human = self.cmd_player.unwrap_or(player);
        self.humans_gone |= 1u32.checked_shl(human as u32).unwrap_or(0);
        self.notices.push((0x4a + dropped as u16, human));
        let others = (0..self.human_nation.len().min(32) as u8).any(|h| {
            h != human && self.nation_of(h) == player && self.humans_gone & 1 << h == 0 && (h >= 8 || self.player_types[h as usize] == 2)
        });
        if !others && self.enhanced {
            self.ai_take_over(d, player);
        } else if !others {
            if dropped {
                self.player_dropped(d, player);
            } else {
                self.leave_game(d, player);
            }
        }
        // 0x49a740: clear the human's selection.
        if let Some(sel) = self.selections.get_mut(human as usize) {
            *sel = [NIL; 12];
        }
        // 0x4c40f0: Storm's player count (Ordinal_109) into 0x57f1e1, which nothing reads
        // (refs.py: the one write at 0x4c4135); its failure popup 0x4bb0b0 is networking.
    }

    /// 0x4865d0: run one command packet from `player`, whose selection is `sel`.
    fn receive_command(&mut self, d: &Data, player: u8, sel: &[u32], p: &[u8]) {
        let u16_at = |o: usize| p.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let byte = |o: usize| p.get(o).copied().unwrap_or(0);
        match byte(0) {
            0x0d => self.command_vision(player, u16_at(1)),
            0x0e => self.command_alliance(d, player, u32::from_le_bytes([byte(1), byte(2), byte(3), byte(4)])),
            0x0c => {
                // 0x4c23c0
                let (order, tx, ty, t) = (byte(1), u16_at(2), u16_at(4), u16_at(6));
                self.command_build_sel(d, player, sel, order, tx as i16, ty as i16, t);
            }
            0x14 => {
                // 0x4c2370
                let (x, y, h, ty, q) = (u16_at(1), u16_at(3), u16_at(5), u16_at(7), byte(9));
                if x < self.map_px.0 && y < self.map_px.1 {
                    let t = self.unit_from_handle(h as u32).unwrap_or(NIL);
                    self.command_right_click(d, player, sel, (x as i16, y as i16), t, ty, q != 0);
                }
            }
            0x15 => {
                // 0x4c2320
                let (x, y, h, ty, order, q) = (u16_at(1), u16_at(3), u16_at(5), u16_at(7), byte(9), byte(10));
                if x < self.map_px.0 && y < self.map_px.1 {
                    let t = self.unit_from_handle(h as u32).unwrap_or(NIL);
                    self.command_targeted_order(d, player, sel, (x as i16, y as i16), t, ty, order, q != 0);
                }
            }
            0x09 | 0x0a | 0x0b => {
                // 0x4c2750 / 0x4c2560 / 0x4bfb40
                let n = byte(1) as usize;
                if p.len() < 2 + n * 2 {
                    return;
                }
                let hs: Vec<u16> = (0..n).map(|i| u16_at(2 + i * 2)).collect();
                match byte(0) {
                    0x09 => self.command_select(d, player, &hs),
                    0x0a => self.command_select_add(d, player, &hs),
                    _ => self.command_select_remove(d, player, &hs),
                }
            }
            0x13 => self.command_hotkey(d, player, byte(1), byte(2)),
            // 0x4c0ad0: only with the template's cheats flag (0x596876 == template[0x11]).
            0x12 if self.template[0x11] == 1 => self.command_cheat(d, u32::from_le_bytes([byte(1), byte(2), byte(3), byte(4)])),
            0x08 => self.command_game_flow(),
            0x0f => self.command_game_speed(byte(1)),
            0x10 => self.command_pause(player),
            0x11 => self.command_resume(player),
            // 0x4bf820: net-slot table 0x66fe20 only (flag bit 2 set / cleared for '9'); not sim state.
            0x38 | 0x39 => self.command_net_slot_flag(),
            0x18 => self.command_cancel_construction(d, player, sel),
            0x19 => self.command_cancel_morph(d, player, sel),
            0x20 => self.command_cancel_train(d, player, sel, u16_at(1)),
            0x1a => self.command_stop(d, player, sel, byte(1) != 0),
            0x1e => self.command_return_cargo(d, player, sel, byte(1) != 0),
            0x1f => self.command_train_sel(d, player, sel, u16_at(1)),
            0x27 => self.command_train_fighter(d, player, sel),
            0x2a => self.command_archon_merge(d, player, sel),
            0x5a => self.command_dark_archon_meld(d, player, sel),
            0x2b => self.command_hold(d, player, sel, byte(1) != 0),
            0x2c => self.command_burrow(d, player, sel, byte(1) != 0),
            0x2d => self.command_unburrow(d, player, sel),
            0x36 => self.command_stim(d, player, sel),
            0x57 => self.command_leave_game(d, player, byte(1)),
            super::enhanced::CMD_JOIN => self.enhanced_join(d, p),
            0x58 => self.command_minimap_ping(player, u16_at(1), u16_at(3)),
            0x55 => self.command_latency(player, byte(1)),
            0x21 => self.command_cloak(d, player, sel),
            0x22 => self.command_decloak(d, player, sel),
            0x23 => self.command_unit_morph(d, player, sel, u16_at(1)),
            0x35 => self.command_building_morph(d, player, sel, u16_at(1)),
            0x25 => self.command_unsiege(d, player, sel, byte(1) != 0),
            0x26 => self.command_siege(d, player, sel, byte(1) != 0),
            0x28 => self.command_unload_all(d, player, sel, byte(1) != 0),
            0x29 => self.command_unload(d, player, u16_at(1)),
            0x2f => self.command_lift(d, player, sel, u16_at(1) as i16, u16_at(3) as i16),
            0x30 => self.command_research(d, player, sel, byte(1)),
            0x31 => self.command_cancel_research(d, player, sel),
            0x32 => self.command_upgrade(d, player, sel, byte(1)),
            0x33 => self.command_cancel_upgrade(d, player, sel),
            // 0x4c1430 / 0x4c1240 / 0x4c1050: carrier stop, reaver stop, order nothing.
            0x1b => self.command_order_now_sel(d, player, sel, 0x34),
            0x1c => self.command_order_now_sel(d, player, sel, 7),
            0x1d => self.command_order_now_sel(d, player, sel, 0x17),
            0x2e => self.command_cancel_nuke(sel),
            0x34 => self.command_cancel_addon(d, player, sel),
            0x5c => {
                // 0x4865d0 case 0x5c (0x52 bytes: command, sender slot, 80 text bytes) -> 0x48d1c0.
                if let Some(t) = p.get(2..0x52) {
                    self.chat.push((byte(1), t.to_vec()));
                }
            }
            _ => todo_port!("0x4865d0", "command receiver not ported yet"),
        }
    }
}

/// 0x4914b0: what a remembered fog unit of type `ty` allows tech `tech` (0 or the
/// stat_txt error).
fn fog_target_error(tech: u8, ty: u16) -> u16 {
    match tech {
        6 | 7 => 0x36d,
        0xc => {
            if ty == 0x6a { 0 } else { 0x366 }
        }
        0x10 => 0x381,
        _ => 0x36c,
    }
}
