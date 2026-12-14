//! This module contains the geometric rules that the automatic referee checks.

use std::f32::consts::PI;

use enum_map::EnumMap;

use game_controller_core::types::{
    Game, Penalty, Phase, PlayerNumber, SetPlay, Side, SideMapping, State,
};

use crate::{index, FieldDimensions, PlayerPose, World, NUM_PLAYERS};

/// This function returns the factor that transforms x-coordinates between the global coordinate
/// system and the coordinate system of a team, in which the own goal is at negative x and the
/// opponent goal at positive x (the transformation is its own inverse).
pub fn side_to_sign(side: Side, side_mapping: SideMapping) -> f32 {
    // The left goal is at positive global x.
    if (side == Side::Home) == (side_mapping == SideMapping::HomeDefendsLeftGoal) {
        -1.0
    } else {
        1.0
    }
}

/// This function normalizes an angle to [-pi, pi).
pub fn normalize_angle(angle: f32) -> f32 {
    (angle + PI).rem_euclid(2.0 * PI) - PI
}

impl PlayerPose {
    /// This function returns how far the player reaches beyond the line `sign * x = line` (with
    /// `sign` being 1 or -1), or [None] if it is completely on the other side.
    pub fn depth_beyond_x(&self, sign: f32, line: f32) -> Option<f32> {
        self.depth_beyond(|[x, _]| sign * x, line)
    }

    /// This function returns how far the player reaches beyond the line `sign * y = line` (with
    /// `sign` being 1 or -1), or [None] if it is completely on the other side.
    pub fn depth_beyond_y(&self, sign: f32, line: f32) -> Option<f32> {
        self.depth_beyond(|[_, y]| sign * y, line)
    }

    /// This function returns how far the player reaches beyond a line, given by a function that
    /// maps a point to its coordinate perpendicular to the line and that coordinate of the line.
    fn depth_beyond(&self, coordinate: impl Fn([f32; 2]) -> f32, line: f32) -> Option<f32> {
        self.depth(coordinate([self.x, self.y]) + self.radius - line, || {
            self.footprint
                .iter()
                .flatten()
                .map(|&vertex| coordinate(vertex) - line)
                .reduce(f32::max)
        })
    }

    /// This function returns how far the player is inside a circle, i.e. the distance from the
    /// closest point where it would be completely outside, or [None] if it is completely outside.
    pub fn depth_in_circle(&self, [x, y]: [f32; 2], radius: f32) -> Option<f32> {
        self.depth(
            radius + self.radius - (self.x - x).hypot(self.y - y),
            || {
                self.footprint
                    .iter()
                    .filter(|polygon| !polygon.is_empty())
                    .map(|polygon| radius - distance_to_polygon(polygon, [x, y]))
                    .reduce(f32::max)
            },
        )
    }

    /// This function checks an area in two phases: The broad phase uses the depth of the bounding
    /// circle of the player inside the area. Only if that is inside, the narrow phase computes
    /// the depth of the footprint, which is [None] if the player doesn't have one, in which case
    /// the bounding circle decides.
    fn depth(&self, broad: f32, narrow: impl FnOnce() -> Option<f32>) -> Option<f32> {
        (broad > 0.0)
            .then(|| narrow().unwrap_or(broad))
            .filter(|&depth| depth > 0.0)
    }
}

/// This function returns the distance between a point and a polygon (zero if the point is inside).
/// The polygon doesn't have to be convex and may degenerate to a line segment or a point.
fn distance_to_polygon(polygon: &[[f32; 2]], [x, y]: [f32; 2]) -> f32 {
    let mut inside = false;
    let mut distance = f32::INFINITY;
    // Each vertex is paired with its successor (the first one follows the last).
    for (&[ax, ay], &[bx, by]) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        let (ex, ey) = (bx - ax, by - ay);
        let squared_length = ex * ex + ey * ey;
        let t = if squared_length > 0.0 {
            (((x - ax) * ex + (y - ay) * ey) / squared_length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        distance = distance.min((x - ax - t * ex).hypot(y - ay - t * ey));
        // A ray from the point in positive x-direction crosses this edge.
        if (ay > y) != (by > y) && x < ax + (y - ay) / ey * ex {
            inside = !inside;
        }
    }
    if inside {
        0.0
    } else {
        distance
    }
}

/// This struct describes how far a player is inside certain areas. A value is the distance from
/// the closest point where the player would be completely outside the area, or [None] if the
/// player is completely outside.
#[derive(Clone, Copy, Debug)]
pub struct Margins {
    /// The margin with respect to the own goal area.
    pub own_goal_area: Option<f32>,
    /// The margin with respect to the own penalty area.
    pub own_penalty_area: Option<f32>,
    /// The margin with respect to the opponent penalty area.
    pub opponent_penalty_area: Option<f32>,
}

/// This function computes the margins of all players that are present.
pub fn compute_margins(
    game: &Game,
    world: &World,
    field: &FieldDimensions,
) -> EnumMap<Side, [Option<Margins>; NUM_PLAYERS]> {
    EnumMap::from_fn(|side| {
        let sign = side_to_sign(side, game.sides);
        world.players[side].each_ref().map(|pose| {
            pose.as_ref().map(|pose| {
                // A player is only inside an area if it is beyond all of its lines, and the
                // closest way out is across the line that it is the least beyond.
                let shallowest = |a: Option<f32>, b: Option<f32>| Some(a?.min(b?));
                let within_width = |width: f32| {
                    shallowest(
                        pose.depth_beyond_y(1.0, -width * 0.5),
                        pose.depth_beyond_y(-1.0, -width * 0.5),
                    )
                };
                // The own goal line is at negative x in the coordinate system of the team.
                let beyond_own =
                    |length: f32| pose.depth_beyond_x(-sign, field.length * 0.5 - length);
                let beyond_opponent =
                    |length: f32| pose.depth_beyond_x(sign, field.length * 0.5 - length);
                let y_goal_area = within_width(field.goal_area_width);
                let y_penalty_area = within_width(field.penalty_area_width);
                Margins {
                    own_goal_area: shallowest(y_goal_area, beyond_own(field.goal_area_length)),
                    own_penalty_area: shallowest(
                        y_penalty_area,
                        beyond_own(field.penalty_area_length),
                    ),
                    opponent_penalty_area: shallowest(
                        y_penalty_area,
                        beyond_opponent(field.penalty_area_length),
                    ),
                }
            })
        })
    })
}

/// This function determines which player of the kicking team is allowed to take a kick-off or
/// penalty kick, i.e. the one closest to the mark (but not on it) in the respective area.
pub fn determine_kicking_player(
    game: &Game,
    world: &World,
    field: &FieldDimensions,
    margins: &EnumMap<Side, [Option<Margins>; NUM_PLAYERS]>,
    side: Side,
) -> Option<PlayerNumber> {
    let sign = side_to_sign(side, game.sides);
    PlayerNumber::all()
        .filter(|&player| game.teams[side][player].penalty == Penalty::NoPenalty)
        .filter_map(|player| {
            let pose = world.players[side][index(player)].as_ref()?;
            let margins = margins[side][index(player)]?;
            match game.set_play {
                SetPlay::KickOff => {
                    let mark = [0.0, 0.0];
                    let distance = pose.x.hypot(pose.y);
                    (pose.depth_beyond_x(sign, -field.line_width * 0.5).is_some()
                        && pose
                            .depth_in_circle(mark, field.center_circle_radius)
                            .is_some()
                        && pose.depth_in_circle(mark, field.mark_radius).is_none())
                    .then_some((player, distance))
                }
                SetPlay::PenaltyKick => {
                    let mark = [sign * field.penalty_mark_x(), 0.0];
                    let distance = (pose.x - mark[0]).hypot(pose.y);
                    ((margins.opponent_penalty_area.is_some()
                        || pose
                            .depth_in_circle(mark, field.center_circle_radius)
                            .is_some())
                        && pose.depth_in_circle(mark, field.mark_radius).is_none())
                    .then_some((player, distance))
                }
                _ => None,
            }
        })
        .min_by(|(_, distance1), (_, distance2)| distance1.total_cmp(distance2))
        .map(|(player, _)| player)
}

/// This function checks whether a player is completely outside the field of play.
pub fn is_outside_field(pose: &PlayerPose, field: &FieldDimensions) -> bool {
    pose.x.abs() > field.length * 0.5 + pose.radius
        || pose.y.abs() > field.width * 0.5 + pose.radius
}

/// This function returns the x-coordinates (in the coordinate system of a team) at which a
/// penalized player may be placed, in the order in which they should be tried: starting at
/// `start`, with increasing distance, alternating towards the own goal line and the halfway line.
/// Coordinates beyond `min` (own goal line) or `max` (halfway line) are skipped, so once one bound
/// is reached, only the other direction is continued.
pub fn penalty_placement_candidates(start: f32, min: f32, max: f32, step: f32) -> Vec<f32> {
    // This can only happen for degenerate dimensions (or NaN), for which clamp would panic.
    if min.is_nan() || max.is_nan() || min > max {
        return vec![(min + max) * 0.5];
    }
    let start = start.clamp(min, max);
    let mut candidates = vec![start];
    if step <= 0.0 {
        return candidates;
    }
    for k in 1.. {
        let towards_goal_line = start - k as f32 * step;
        let towards_halfway_line = start + k as f32 * step;
        if towards_goal_line < min && towards_halfway_line > max {
            break;
        }
        if towards_goal_line >= min {
            candidates.push(towards_goal_line);
        }
        if towards_halfway_line <= max {
            candidates.push(towards_halfway_line);
        }
    }
    candidates
}

/// This function returns how far the center of a player is beyond the edge of the carpeted area
/// (negative if it is inside).
pub fn carpet_excess(pose: &PlayerPose, field: &FieldDimensions) -> f32 {
    (pose.x.abs() - (field.length * 0.5 + field.border_strip_width))
        .max(pose.y.abs() - (field.width * 0.5 + field.border_strip_width))
}

/// This function checks whether the ball can be placed at a spot, i.e. no player is there.
pub fn is_spot_free(world: &World, field: &FieldDimensions, [x, y]: [f32; 2]) -> bool {
    !world
        .players
        .values()
        .flatten()
        .flatten()
        .any(|pose| (pose.x - x).hypot(pose.y - y) < pose.radius + field.ball_radius)
}

/// This function returns the free spot closest to a blocked one along a direction (trying both
/// ways), but at most `max_shift` away from it and inside the field.
pub fn free_spot_along(
    world: &World,
    field: &FieldDimensions,
    [x, y]: [f32; 2],
    [dx, dy]: [f32; 2],
    max_shift: f32,
) -> Option<[f32; 2]> {
    let step = field.ball_radius;
    // This would never end otherwise.
    if step.is_nan() || step <= 0.0 {
        return None;
    }
    let max_x = field.goal_line_x();
    let max_y = field.touchline_y();
    (1..)
        .map(|k| k as f32 * step)
        .take_while(|&shift| shift <= max_shift)
        .flat_map(|shift| [shift, -shift])
        .map(|shift| {
            [
                (x + shift * dx).clamp(-max_x, max_x),
                (y + shift * dy).clamp(-max_y, max_y),
            ]
        })
        .find(|&spot| is_spot_free(world, field, spot))
}

/// This function checks a very crude approximation of leaving the field, i.e. whether an
/// unpenalized player is outside the carpeted area by more than `allowance`.
pub fn is_leaving_the_field(
    game: &Game,
    world: &World,
    field: &FieldDimensions,
    side: Side,
    player: PlayerNumber,
    allowance: f32,
) -> bool {
    let Some(pose) = &world.players[side][index(player)] else {
        return false;
    };
    game.teams[side][player].penalty == Penalty::NoPenalty && carpet_excess(pose, field) > allowance
}

/// This function checks whether a player is on its own goal line between the goal posts.
pub fn is_on_own_goal_line(team_x: f32, pose: &PlayerPose, field: &FieldDimensions) -> bool {
    pose.y.abs() <= field.goal_width * 0.5 && (team_x + field.goal_line_x()).abs() <= pose.radius
}

/// This function returns the number of players of a team that are on the field, i.e. that are
/// present (according to the given poses) and not penalized.
pub fn players_on_field(
    game: &Game,
    poses: &[Option<PlayerPose>; NUM_PLAYERS],
    side: Side,
) -> usize {
    PlayerNumber::all()
        .filter(|&player| {
            game.teams[side][player].penalty == Penalty::NoPenalty && poses[index(player)].is_some()
        })
        .count()
}

/// This function returns whether the avoidance region of a free kick (including goal kicks, corner
/// kicks and throw-ins) is currently in effect.
pub fn is_avoidance_region_active(game: &Game) -> bool {
    game.phase != Phase::PenaltyShootout
        && game.state == State::Playing
        && !game.stopped
        && game.kicking_side.is_some()
        && matches!(
            game.set_play,
            SetPlay::GoalKick
                | SetPlay::DirectFreeKick
                | SetPlay::IndirectFreeKick
                | SetPlay::ThrowIn
                | SetPlay::CornerKick
        )
}

/// This function checks whether a player of the defending team is within the avoidance region of
/// a free kick and returns how deep it is inside. Players on their own goal line between the goal
/// posts are exempt.
///
/// The depth is the length of the shortest way out of the region (which is what the player has to
/// walk), relative to the maximum depth of the respective part of the region (the circle around
/// the ball or a penalty area), so it is at most about 1. If the player is inside multiple parts,
/// the largest value is returned.
pub fn avoidance_depth(
    game: &Game,
    world: &World,
    field: &FieldDimensions,
    margins: &EnumMap<Side, [Option<Margins>; NUM_PLAYERS]>,
    side: Side,
    player: PlayerNumber,
) -> Option<f32> {
    if !is_avoidance_region_active(game)
        || game.kicking_side != Some(-side)
        || game.teams[side][player].penalty != Penalty::NoPenalty
    {
        return None;
    }
    let (Some(pose), Some(m)) = (
        &world.players[side][index(player)],
        margins[side][index(player)],
    ) else {
        return None;
    };
    let sign = side_to_sign(side, game.sides);
    if is_on_own_goal_line(sign * pose.x, pose, field) {
        return None;
    }
    let [ball_x, ball_y, _] = world.ball;
    // The avoidance region of a goal kick is the kicking team's penalty area. For free kicks
    // inside the defenders' penalty area, the defenders must also be outside of it.
    let ball_team_x = sign * ball_x;
    let ball_in_own_penalty_area = ball_team_x <= -field.length * 0.5 + field.penalty_area_length
        && ball_y.abs() <= field.penalty_area_width * 0.5;
    // The deepest a robot can be inside a penalty area is on the goal line, where the closest way
    // out is the front or one of the sides.
    let penalty_area_depth = field
        .penalty_area_length
        .min(field.penalty_area_width * 0.5)
        + pose.radius;
    [
        (
            pose.depth_in_circle([ball_x, ball_y], field.center_circle_radius),
            field.center_circle_radius,
        ),
        (
            m.opponent_penalty_area
                .filter(|_| game.set_play == SetPlay::GoalKick),
            penalty_area_depth,
        ),
        (
            m.own_penalty_area.filter(|_| ball_in_own_penalty_area),
            penalty_area_depth,
        ),
    ]
    .into_iter()
    .filter_map(|(depth, maximum)| Some(depth? / maximum))
    .reduce(f32::max)
}

/// This function returns the players of a team that exceed the limit of three players in the own
/// goal area. If `prefer_newcomers` is set, players that were not inside before (according to
/// `previously_inside`) are chosen first. Otherwise (and among those), the players closest to the
/// border of the goal area (and then those with higher numbers) are chosen.
pub fn goal_area_excess(
    game: &Game,
    margins: &EnumMap<Side, [Option<Margins>; NUM_PLAYERS]>,
    side: Side,
    previously_inside: &[bool; NUM_PLAYERS],
    prefer_newcomers: bool,
) -> Vec<PlayerNumber> {
    let mut inside: Vec<(PlayerNumber, f32)> = PlayerNumber::all()
        .filter(|&player| game.teams[side][player].penalty == Penalty::NoPenalty)
        .filter_map(|player| Some((player, margins[side][index(player)]?.own_goal_area?)))
        .collect();
    let excess = inside.len().saturating_sub(MAX_PLAYERS_IN_GOAL_AREA);
    inside.sort_by(|(player1, margin1), (player2, margin2)| {
        let newcomer =
            |player: &PlayerNumber| prefer_newcomers && !previously_inside[index(*player)];
        newcomer(player2)
            .cmp(&newcomer(player1))
            .then(margin1.total_cmp(margin2))
            .then(u8::from(*player2).cmp(&u8::from(*player1)))
    });
    inside
        .into_iter()
        .take(excess)
        .map(|(player, _)| player)
        .collect()
}

/// The maximum number of players of a team that may be in the own goal area.
const MAX_PLAYERS_IN_GOAL_AREA: usize = 3;

/// This enumerates the results of checking the position of a player.
pub enum Positioning {
    /// The player is positioned legally.
    Legal,
    /// The player is positioned illegally.
    Illegal,
    /// The player is positioned illegally unless it is the designated kicker.
    IllegalUnlessKicker,
    /// The player is in the avoidance region of a free kick, with the given relative depth (see
    /// [avoidance_depth]). Whether this is illegal depends on how much time it has had to leave.
    InAvoidanceRegion(f32),
}

/// This function checks if a player is illegally positioned with respect to the rules of the
/// current set play. The limit of players in the goal area is checked by [goal_area_excess].
pub fn is_illegally_positioned(
    game: &Game,
    world: &World,
    field: &FieldDimensions,
    margins: &EnumMap<Side, [Option<Margins>; NUM_PLAYERS]>,
    side: Side,
    player: PlayerNumber,
) -> Positioning {
    use Positioning::{Illegal, IllegalUnlessKicker, InAvoidanceRegion, Legal};

    if game.phase == Phase::PenaltyShootout
        || !matches!(game.state, State::Set | State::Playing)
        || game.teams[side][player].penalty != Penalty::NoPenalty
    {
        return Legal;
    }
    let (Some(pose), Some(m)) = (
        &world.players[side][index(player)],
        margins[side][index(player)],
    ) else {
        return Legal;
    };
    let sign = side_to_sign(side, game.sides);
    let team_x = sign * pose.x;

    let is_kicking_team = game.kicking_side == Some(side);
    match game.set_play {
        SetPlay::KickOff => {
            let in_opponent_half = pose.depth_beyond_x(sign, -field.line_width * 0.5).is_some();
            let in_center_circle = pose
                .depth_in_circle([0.0, 0.0], field.center_circle_radius)
                .is_some();
            let on_center_mark = pose
                .depth_in_circle([0.0, 0.0], field.mark_radius)
                .is_some();
            if is_kicking_team {
                if game.state == State::Set && on_center_mark {
                    Illegal
                } else if !in_opponent_half {
                    Legal
                } else if !in_center_circle {
                    Illegal
                } else {
                    IllegalUnlessKicker
                }
            } else if in_opponent_half || in_center_circle {
                Illegal
            } else {
                Legal
            }
        }
        SetPlay::PenaltyKick => {
            if is_kicking_team {
                let mark_x = field.penalty_mark_x();
                let mark = [sign * mark_x, 0.0];
                // No player may stand on the mark in Set or be beyond it.
                if (game.state == State::Set
                    && pose.depth_in_circle(mark, field.mark_radius).is_some())
                    || team_x > mark_x
                {
                    Illegal
                } else if m.opponent_penalty_area.is_some()
                    || pose
                        .depth_in_circle(mark, field.center_circle_radius)
                        .is_some()
                {
                    IllegalUnlessKicker
                } else {
                    Legal
                }
            } else if game.teams[side].goalkeeper == Some(player) {
                // The goalkeeper is placed on the goal line when entering Set. Leaving it early in
                // Playing results in a goal instead of a penalty.
                Legal
            } else {
                let own_mark_x = -field.penalty_mark_x();
                if m.own_penalty_area.is_some()
                    || team_x < own_mark_x
                    || pose
                        .depth_in_circle([sign * own_mark_x, 0.0], field.center_circle_radius)
                        .is_some()
                {
                    Illegal
                } else {
                    Legal
                }
            }
        }
        SetPlay::GoalKick
        | SetPlay::DirectFreeKick
        | SetPlay::IndirectFreeKick
        | SetPlay::ThrowIn
        | SetPlay::CornerKick => avoidance_depth(game, world, field, margins, side, player)
            .map_or(Legal, InAvoidanceRegion),
        SetPlay::NoSetPlay => Legal,
    }
}

#[cfg(test)]
mod tests {
    use crate::Polygon;

    use super::*;

    /// This function creates an axis-aligned rectangle.
    fn rectangle(x: f32, y: f32, length: f32, width: f32) -> Polygon {
        let (l, w) = (length * 0.5, width * 0.5);
        vec![
            [x - l, y - w],
            [x + l, y - w],
            [x + l, y + w],
            [x - l, y + w],
        ]
    }

    /// This function creates a player at (1, 0) with a radius of 0.25 m.
    fn pose(footprint: Vec<Polygon>) -> PlayerPose {
        PlayerPose {
            x: 1.0,
            y: 0.0,
            theta: 0.0,
            radius: 0.25,
            footprint,
        }
    }

    /// These are two feet (0.2 m x 0.1 m) next to each other around the pose.
    fn feet() -> Vec<Polygon> {
        vec![
            rectangle(1.0, 0.1, 0.2, 0.1),
            rectangle(1.0, -0.1, 0.2, 0.1),
        ]
    }

    /// This function checks that two values are equal up to rounding errors.
    fn assert_close(actual: Option<f32>, expected: f32) {
        assert!(
            actual.is_some_and(|actual| (actual - expected).abs() < 1e-5),
            "{actual:?} != {expected}"
        );
    }

    #[test]
    fn pose_without_footprint_is_a_circle() {
        // Empty polygons are not a footprint either.
        for pose in [pose(vec![]), pose(vec![vec![], vec![]])] {
            assert_close(pose.depth_in_circle([0.0, 0.0], 0.85), 0.1);
            assert_eq!(pose.depth_in_circle([0.0, 0.0], 0.75), None);
            assert_eq!(pose.depth_in_circle([0.0, 0.0], 0.5), None);
            assert_close(pose.depth_beyond_x(-1.0, -0.8), 0.05);
            assert_eq!(pose.depth_beyond_x(1.0, 1.5), None);
            assert_close(pose.depth_beyond_y(1.0, 0.0), 0.25);
            assert_eq!(pose.depth_beyond_y(-1.0, 0.3), None);
        }
    }

    #[test]
    fn footprint_decides_inside_bounding_circle() {
        let pose = pose(feet());
        // The bounding circle is 0.1 m inside, but the closest points of the feet (the corners at
        // (0.9, +-0.05)) are still outside.
        assert_eq!(pose.depth_in_circle([0.0, 0.0], 0.85), None);
        assert_close(
            pose.depth_in_circle([0.0, 0.0], 0.95),
            0.95 - 0.9f32.hypot(0.05),
        );
        // A circle between the feet doesn't touch them, one below a foot does.
        assert_eq!(pose.depth_in_circle([1.0, 0.0], 0.03), None);
        assert_close(pose.depth_in_circle([1.05, 0.1], 0.03), 0.03);
        // The feet reach to x = 0.9 m and y = +-0.15 m.
        assert_eq!(pose.depth_beyond_x(-1.0, -0.8), None);
        assert_close(pose.depth_beyond_x(-1.0, -1.0), 0.1);
        assert_close(pose.depth_beyond_y(1.0, 0.0), 0.15);
        assert_eq!(pose.depth_beyond_y(-1.0, 0.2), None);
    }

    #[test]
    fn broad_phase_rejects_before_footprint() {
        // This footprint is not within the bounding circle, so it is never looked at as long as
        // the bounding circle is outside.
        let pose = pose(vec![rectangle(0.0, 0.0, 0.2, 0.2)]);
        assert_eq!(pose.depth_in_circle([0.0, 0.0], 0.5), None);
        assert_eq!(pose.depth_beyond_x(-1.0, -0.5), None);
    }

    #[test]
    fn degenerate_polygons() {
        assert_eq!(distance_to_polygon(&[[1.0, 1.0]], [1.0, 3.0]), 2.0);
        assert_eq!(
            distance_to_polygon(&[[0.0, 1.0], [2.0, 1.0]], [1.0, 3.0]),
            2.0
        );
        assert_eq!(
            distance_to_polygon(&[[0.0, 1.0], [2.0, 1.0]], [3.0, 1.0]),
            1.0
        );
        assert_eq!(
            distance_to_polygon(&[[0.0, 1.0], [0.0, 1.0]], [0.0, 0.0]),
            1.0
        );
    }

    #[test]
    fn concave_polygon() {
        // An L-shape: the notch is outside.
        let polygon = [
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0],
            [0.0, 2.0],
        ];
        assert_eq!(distance_to_polygon(&polygon, [0.5, 1.5]), 0.0);
        assert_eq!(distance_to_polygon(&polygon, [1.5, 1.5]), 0.5);
    }
}
