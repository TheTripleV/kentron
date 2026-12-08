# kentron fixes for occreview: task list

Branch `occreview-fixes` on the TheTripleV fork, based on kentron 0.23.0.

## How results are measured

- **Corpus:** 1069 interference pairs taken from the Taiyaki assembly. Each pair has OCCT's adaptive volume of its common, plus a tolerance band (largest edge tolerance × area).
  - Where kentron and OCCT disagree, the referee is the common volume sampled with OCCT's point classifier. This uses neither kernel's boolean.
  - Scripts: `krun.py` runs the corpus, `score.py` scores it, `adjudicate.py` is the referee.
- **Full benchmark:** `kbench2.py` runs interference (4387 jobs) and clearance (481 jobs) on the occreview cache. `cmp2.py` matches results to OCCT's by part pair.
- **Kentron's own tests:** `tools/run_tests.py --quick`. The baseline has 1173 failures: 1059 for missing OCCT data, 114 other. The bar is no new failures.
- The harness scripts and corpus are in the session scratchpad, not in this repo. They can be regenerated from the occreview cache with `corpus.py`.

## Done (commit beb1bdb)

- [x] Tolerant section points: reach, spacing and point fallback widened by face drift.
- [x] Dangling section ends on tolerant faces joined to the boundary (`join_dangling_ends`).
- [x] Line/quadric contact no longer drops roots near the end of a long edge.
- [x] Retry that classifies each region by itself (`each_region`).
- [x] STEP: degenerate pole edges without a 3D curve now split ("Edge#N has no curve").
- [x] Volumes:
  - planar faces without pcurves: exact projection or a fit, replacing `todo!()`;
  - integrals taken about a point on the part;
  - transform-invariant.
- [x] Pcurves on located wires and coedges: placement relative to the face. This fixed "no pcurve for an edge of a face" (59 interference and 11 clearance refusals).
- [x] macOS build (pykentron link args, `.dylib`, thread CPU clock in occt-tests).

Results at beb1bdb:
- Corpus: 1054/1069 right; 997 at v0.23.
- Full benchmark: flags agree with OCCT on 1459/1462 interference pairs and 480/481 clearance pairs; 1 refusal in 4387 jobs.

## Open

Corpus pairs that are still wrong: none (1069/1069 right by volume).

Results that are not valid (`K.problems` on every corpus common; `validscan.py`): 3 of 1069, against 21 at v0.23. Each has one face whose boundary crosses itself. Their shells are closed, so `run_with_sections` takes them at the first attempt.
- [ ] 1024_1052
- [ ] 428_429
- [ ] 996_1028

Fixed since beb1bdb (see Log): 385_615, 466_654, 552_654, 979_1004, 35_82, 428_589, 1024_1052, 996_1028, 1235_1352, 610_619, 101_132, 924_929, 1019_1046, 208_235, 368_516.

Full benchmark at the second commit:
- Interference: kentron's flag agrees with OCCT on 1461/1463 pairs. Both differences are overlaps OCCT misses, confirmed by sampling.
- No errors in 4387 interference jobs.
- Clearance: 480/481 agree.
- Speed: 4.2× OCCT for interference, 3.2× for clearance.

Other open items:
- [ ] `sliced` (`intersect.rs`) takes a whole turn of u as 2π. A periodic B-spline face with another period (the spring in 1019_1046 has period 1) is traced as bounded. No case found where this changes a result, so it is left alone.
- [x] Speed: the corpus now takes 31.3 s, against 33.9 s at v0.23. 12 pairs used to run every retry in `run_with_sections` and give up; they now succeed first time (see Log).
- [ ] Volumes: 4 Taiyaki parts fall outside the band against OCCT adaptive, all under 6e-5 relative. Low priority.
- [x] **Robot 2026 (V9 STEP, 895 solids, 3320 box-overlapping pairs; xbench/robot_*): missed overlaps.** Fixed 2026-12-07. 12 pairs (15 counting 3 negligible ones) gave an empty common where OCCT gives 0.19 to 2121 mm³; next.BREP, reading the Parasolid file, agrees with OCCT on all of them. Now all 12 match OCCT and next.BREP to about 1e-4, with no other robot pair changed and the corpus still 1069/1069. There were four causes, each costing a section an end: (1) an edge stray 1.4933e-3 off its cone against a stated tolerance of 1.4883e-3 (parts 457/475/489/495, eight pairs). A face's drift now also takes how far its edges and vertices are found off its surface, ×1.05. (2) An ellipse lying exactly on its cylinder carried a stated tolerance of 1.8e-2, so the face was taken as a loosely fitted tool and crossings near its sections were never searched (398/809, 640/705). The cutoff now uses the measured stray (`Face::stray`), while `drift` keeps the stated tolerances; lowering `drift` itself broke 5 corpus pairs. (3) A crossing of an exact edge with a tolerant one lies off the section by the edge's stray plus the gap between the edges. The "close" test now allows 2× drift (5/398). (4) A corner lying on both surfaces (to 1e-14) sat 1.2e-6 off a plane–cylinder section line, so it was rejected. It is now accepted within 10× on_tol (566/587). Regression tests use cropped fixtures (`boolean/tests/robot_*.brep`). Still open: the 2 refused pairs and the ~1e-4 differences (items below).
- [x] **Safety net for missed overlaps.** Added 2026-12-07. `interference` now gives an error where the common comes out empty but a mesh node of one solid's boundary lies inside the other, deeper than `DEPTH` (1e-2). Before the section fixes it would have caught 11 of the 12 missed robot overlaps; the 0.19 mm³ sliver is too thin. After them it flags 4 of the robot's 2704 empty commons. One is genuine: 253/258, where OCCT finds 0.005 mm³. The other three involve part 494/479, whose p-curves are badly off (a period apart; 0.063 from their edges), so kentron's classifier puts points inside it that OCCT puts outside. That is itself a kentron weakness on that part. It costs about 1.7 s per 150 empty pairs, against 2.9 s for the gap distance `interference` already computes. pykentron gains `interference(a, b) -> (volume, gap)`.
- [ ] Robot part 494 (placed again as 479): kentron's point classification is wrong. A point 43 mm from its boundary comes out "in" where OCCT says "out". Its p-curves are a period apart on Face#18706, and one is 0.063 off its edge.
- [ ] Robot: 2 pairs refused on kentron's own read, 3 on OCCT's solids (4 until 2026-12-08: 140/168, OCCT 0.005, is fixed; see the own-read item). 49/107 on kentron's own read: its common leaves a shell open by every way tried, but both differences close, so an intersection now falls back to A − (A − B): 2864.6303 against next.BREP 2864.6198 and OCCT 2865.4452 (test `a_common_left_open_taken_as_a_less_what_is_outside`, cropped plates). On OCCT's healed solids that route fails too. The open shell itself (below) is still to fix. Pair 49/107 gives "no pcurve for a section edge" (OCCT 2865.45, next.BREP 2864.62). Cause: `Graph::pieces` makes pieces of zero length (first == last) where an edge has a pave at its very end, with a vertex of its own at the end vertex's point. `aligned_pcurve` cannot fit one. Giving such pieces a degenerate pcurve only leaves the shells open, so the pave's vertex and the end vertex need merging before pieces are made. Pair 568/575 gives "the result has a void outside any solid" (OCCT 15.447; next.BREP refuses too). Two more are refused since 2026-12-07 and were wrong before: 253/258 (OCCT 0.005) and the pair at k=2554 (OCCT 25.754, was 35.50). Their results left a shell open by every way tried: A−B came out larger than A (1419.03 against 1418.15), which implied a common of −0.88. `run_with_sections` now gives an error there when the operands' shells were closed, as `united_closed` already did; internal callers that keep only some faces use `difference_open`. The open shells themselves still need a fix (fixture: `boolean/tests/robot_open_difference_*.brep`).
- [ ] Robot: about 61 pairs differ from OCCT by more than 1e-6 relative (24 of them within 1e-4), with no referee yet. On 76 of the 895 parts kentron's own volume differs from OCCT's by more than 1e-6 (up to 2e-4), which may account for them. Referee by sampling, as for the corpus.
- [x] Distance, 248_249 moved apart (xbench distance set: every 5th corpus pair with b moved along x until the parts no longer overlap; 52 cases). `distance` gives 8.983072; OCCT, springrep and cadrs all give 8.971430. Kentron's point on a, (-196.85, -355.6, 11.1125), is on the right plane, x = -196.85, but 0.457 mm below the foot in z. The foot, (-196.85, -355.6, 11.5697), is inside a face (OCCT: `IsInFace`); b's point is on an edge. So the edge-to-face search stops at a boundary point of the face, not at the foot inside it. The other 51 cases agree with OCCT within 1e-6. The foot was refined correctly but thrown away: `surely_on_piece` took it as off the face. The face's mesh nodes are its edges' points, which lie off the plane by up to 1.2e-5, so the mesh is tilted off the plane while its recorded deviation is 0. The point was 1.17e-5 from the mesh, and the allowance was 3e-7. Fixed: on an elementary surface, a piece's deviation now also counts how far its mesh nodes lie off the surface. Test `a_plane_face_whose_edges_lie_off_it_by_their_tolerance` uses a fixture of the face and the line; it fails without the fix, giving 8.98307. Distance set: 52/52 within 1e-6 of OCCT. Test suite: no new failures (run13).

- [x] **STEP reading without OCCT.** Done 2026-12-08. kentron now reads all three robot STEP exports by itself (Taiyaki 1401 solids, Lemon Puff 911, 2026 robot 895; 14–22 s each, names and colours included), and every solid agrees with OCCT's healed read within its tolerance band (largest edge tolerance × area), except where OCCT is wrong. Referee: next.BREP reading the native Parasolid files. Of the solids where kentron and OCCT differ by more than 1e-6, kentron is closer on 121 of 141 (Taiyaki) and 34 of 51 (2026 robot); OCCT is closer by at most 5e-6 relative. Fixes, each as OCCT's reader or healing does it:
  - B-spline surfaces closed in u or v made periodic (`ShapeCustom_Surface::ConvertToPeriodic`, new `BSplineSurface::converted_to_periodic` / `set_u_periodic_as_occt`), so that a band left without its seam gets one. Swept spring wires came out with faces of zero area (Taiyaki spring 78 mm³ against 1322).
  - A loop round the period of a surface closing to a point (a B-spline dome round its tip) given the degenerate edge there, as spheres and cones already were (`pinched_side`). The cap came out as a sliver.
  - Thread helices wound more than 3 periods: `align_periods` now searches around the whole number of periods between the pcurves (a screw: 618 mm³ against 83).
  - Slits (an edge run into a face and straight back out, its two uses consecutive, meeting where the surface is regular) dropped from loops (`drop_slits`); their second use was taken for a seam's, a period over.
  - BREP_WITH_VOIDS: each shell turned to enclose material as its role says. Onshape writes a void's closed shell already facing into the void and reverses it again (`ORIENTED_CLOSED_SHELL .F.`), so voids were added, not taken away (0.47% on an 860-face swerve top, 0.16% on a motor).
  - Writer: voids are now written as ISO 10303-42 has them, an `ORIENTED_CLOSED_SHELL(.F.)` of the reversed closed shell. OCCT read kentron's old output of a cube with a void as 64 solids.
  - Tests (`io::step::tests`, fixtures cut from the robots' STEP exports): `a_closed_b_spline_tube_without_its_seam`, `a_b_spline_dome_round_its_tip`, `a_thread_root_wound_many_times_round`, `a_band_with_slits_run_into_it`, `a_void_given_facing_into_it_and_reversed`, `a_void_written_as_a_reversed_oriented_closed_shell`. All six fail on the code before.
  - Not bugs: the Lemon Puff/2026 swerve turret (4 placements) reads 131346.6 mm³ in kentron, 116122.8 in OCCT; next.BREP from Parasolid gives 131347.0. OCCT's healing split its one shell into three and took one for a void. Taiyaki B0322 (a lens): kentron's spherical cap areas match the closed form to 7 digits; OCCT's are 4.6e-5 off. Lemon Puff has two parts modelled twice at the same place (`subshapes` merges them; count solids through `children`).
  - Open: kentron's volume of the Taiyaki extension spring is 5.5e-5 below OCCT's on the same shape; meshes do not converge well enough to referee it. The shaft (Taiyaki 382) still has one face whose boundary crosses itself, which OCCT splits; its volume agrees to 7e-6.
- [x] **Robot booleans on kentron's own read** (`xbench/k_robot_own.py`; no OCCT anywhere: kentron reads the STEP, makes the solids and runs the 3320 box-overlapping pairs). Done 2026-12-08. Of the pairs where kentron and OCCT differ by more than 1e-6 relative and next.BREP (Parasolid) has a common: kentron is nearer on 59, OCCT on 9 (kentron on OCCT's healed solids: 55 and 14). 3 pairs refused (the same 3 as on OCCT's solids), no empty commons where OCCT finds an overlap, and the pairs take 27.8 s against 39.3 s on OCCT's solids. E.g. 447.043 against next.BREP 447.037 and OCCT 447.811; 5542.0030 against 5542.0031 and OCCT 5542.0609; 2120.6511 against 2120.6514 and OCCT 2120.7916. Fixed on the way:
  - **Edge tolerances measured between knots** (`io/faces.rs` `deviation_samples`). The reader measured how far a p-curve on its surface strays from its edge at 9 points. A gear's hex-bore strip has edges that meet it only at their knots, an eighth of their range apart, and stray 4.64e-3 between them: they were read with tolerance 7e-7, so the boolean took them as exact and missed the section along the strip (5 pairs came out empty, e.g. gear on hex shaft 72/126; OCCT reads 4.0e-3). Now 4 points in each knot span of either curve. Test `edges_off_their_strip_between_their_knots`.
  - **Holes across a seam** (`io/faces.rs` `join_straddling_holes`). A tube with radial holes, read without its seam: two hole outlines cross where the seam was added (one starts on it), so no placement puts them inside the face's period and the boundary crossed itself (`K.problems`). As OCCT's healing leaves them: the hole split at its second crossing, the seam split at both and its stretch between them dropped, the hole's two parts joined into the outer loop on either side of the period (9 edges on each wall, as OCCT). Pair 725/726 had been refused. Test `radial_holes_across_a_tube_seam`.
  - **A dip through a surface in a curve's first or last step** (`boolean/intersect.rs` `contact_from`). A hex shaft's bore seam (575 mm, sampled every 18 mm) passes through a screw's 45° chamfer cone and its far nappe 4.2 mm apart, between the first two samples, both off the cone on the same side. Turning points were looked for only around interior samples, so the crossing was missed, the bore stayed whole and the common's shell open (157/168, 157/253; OCCT 26.391170). Now around end samples too, where the dip goes deeper than 1e3 × the classifying distance either side (a 1e-5 graze of walls meeting at a sine of 0.03 near a vertex is no crossing; `mirrored_hinged_walls_crossing_the_plane_at_two_branches`). Test `a_long_seam_through_a_chamfer_cone_within_its_first_step`. This also fixes the robot pair 140/168 on OCCT's solids (refused; OCCT 0.005) and k=1175 (empty): both now 0.0049796387, next.BREP's value to 10 digits.
  - **Strips a hair out of parallel** (`boolean/intersect.rs` `along_extrusion`). k=1036 (209/274, two meshing gears) gave 57.85 on either read where OCCT gives 70.248 and next.BREP 70.242: one overlap of teeth was missing. The teeth are B-spline strips straight along the gears' axes, placed a rotation of 1.6e-7 apart; closed-form lines needed the directions within 1e-12, so the pair was traced, and the tracer gave up at a crossing on the strip's end (`march::trace` returns `None`) and the grid fallback found nothing. Directions now count as one where their angle × the faces' length is within a tenth of the faces' drift (tolerant faces only; here 3e-6 against 7.5e-4). k=1036 now 70.2484 on both reads, and k=3130 moved to OCCT's value. Test `gear_teeth_placed_a_hair_out_of_parallel` (cropped fixture; 33.85 before, OCCT 46.2463).
  - Own read against next.BREP now: kentron nearer on 59 differing pairs, OCCT on 7 (by at most 0.069); on OCCT's solids 55 and 12. Still open: three pairs at 41.99/41.92/41.46 (kentron/OCCT/next.BREP; k=687, 1234, 2930), where both kernels are 0.5 off next.BREP.
  - Still open (robustness): `march::trace` gives up when a crossing on a strip's end cannot start a branch, and the grid fallback in `sliced` then misses a section along the strip's length.
- [ ] Booleans: `join_end_paves` (2026-12-08) joins a split point at an edge's very end into the end vertex, so no piece of zero length is made. Pair 49/107 now gets past "no pcurve for a section edge" but leaves a shell open: the coplanar face where the two parts' engraved plates meet loses one inner loop (an engraving outline), and a seam region at z = 126.07 is left open.

## Next, after the current bug list (noted 2026-12-08)

- [x] Look at parasolid-kit / parasolid-core first. parasolid-core (MIT/Apache-2.0, `unsafe` forbidden, no OCCT) parses X_T/X_B and maps them to a plain B-rep model in about 2 s for the 67 MB robot file; it is vendored as `crates/parasolid-core` (0.4.0, commit e388542). parasolid-kit's Python side takes 18.7 s for the same read, and its OCCT conversion fails with our OCP build.
- [x] **Read Parasolid in kentron** (`io::parasolid`, feature `parasolid`; pykentron `read_parasolid`, `read_parasolid_assembly`). Done 2026-12-08. The 2026 robot's V9.x_t reads as 895 solids in the same order as its STEP export, with names, colours and translucency, in about 53 s (bodies in parallel; 88 s summed). Against kentron's STEP read of the same model: none differ by more than 1e-3 relative, 12 by more than 1e-4 (at most 3.8e-4), 41 by more than 1e-5. On the largest differences (#880, #604, #744, #580) the STEP read itself needs edge tolerances up to 1e-2 mm while the Parasolid read is exact (≤ 6e-6 mm), so they are STEP's approximations. What Parasolid stores and STEP does not, and how kentron makes it:
  - Rolling-ball blends (their spine and radius only): a pipe round the spine, along the part of it the blend's faces lie by. The spine is often itself an intersection curve, made over that part only.
  - Intersection curves (the surfaces and a coarse chart): refined onto both surfaces by Newton's steps, from the chart, over the part of it the edge's vertices lie along; marched from the vertices where the chart is too sparse; past a NURBS surface's boundary on its tangent plane only where that is needed to reach the vertices. Their pcurves come from the same feet, each found from the one before, not by projection.
  - Contact curves with a blend boundary: the support's points nearest the spine.
  - Unit tests build small models in memory (`io/parasolid/tests.rs`: box, box with inward planes, cylinder with ring edges, assembly of placed named instances). There is no Parasolid writer to make fixture files, and the team's parts are not ours to ship.
  - Generic kentron speedups on the way (`geometry/fit.rs`): banded elimination in `solve_dense_many`, and a bisection for the knot span. Results are identical.
  - Still open: 490 edges keep a tolerance over 1e-3 mm (100 over 1e-2). Most are tolerant edges given only by their fins' curves (282) or trimmed curves (133), as Parasolid has them. Bodies 302/303 (4 edges, ~3 mm): a blend whose ball (10.16 mm) is larger than its spine's radius of curvature, so the pipe folds over itself there and no single pcurve follows the edge. Volume is still within 1.5e-5 of STEP, but face area is 9% high. The slowest bodies (6, 10, 43, 233: 8–20 s each) spend their time projecting pcurves for contact curves and given curves.
- [x] **kentron's own documents** (`.kentron`; `io::document`, with a dependency-free JSON reader and writer in `io::json`; pykentron `write_document`, `read_document`, `subshape_index`). Done 2026-12-08. One file of named, length-prefixed sections:
  - `shapes`: the exact B-rep, as OCCT's binary BRep (lossless; OCCT and FreeCAD read it as it is).
  - `tree`: JSON with the product structure (names, colours and opacity, placements, materials, layers, shared products), plus names and colours of faces, edges and wires, by their index in `TopExp::MapShapes` order.
  - `design`: the application's own design (features, sketches, constraints, variables), kept verbatim with its media type.
  - Other sections an application adds, kept as they are by readers that don't know them.
  - The 2026 robot's V9.x_t takes 53 s to read as Parasolid. Saved as `.kentron` it reads back in 1.1 s, with identical names, placements, colours and face names, and volumes equal to 2e-15. But it is 222 MB against the X_T's 67 MB: the refined intersection curves are dense, and there is no compression yet (that would need a dependency, or curves made coarser).
- [x] **Names, features and sketches for GUI editing.** kentron doesn't rebuild designs, so a document keeps the application's design whole next to its result. It also names B-rep entities (a feature's name on the faces it made, face colours) so they survive a save. FreeShape stores its whole Part Studio there.
- [x] **FreeShape integration** (`vendor/FreeShape`, branch `kentron`, local commit bf53ca0; FreeShape is GPL-3.0, which can be combined with kentron's AGPL-3.0). With pykentron importable:
  - Parasolid import (Open and Import, with names, colours and face colours).
  - Open/Save as/Export `.kentron`: the Part Studio's features and sketches, plus the exact parts.
  - `FREESHAPE_KERNEL=kentron` runs booleans in kentron, with OCCT as the fallback.
  - On FreeShape's 755 runnable non-GUI tests (pytest, PySide6, ezdxf and gmsh aren't installed here, so a small stand-in runs them), results with kentron's booleans match OCCT's exactly; kentron does 916 of the 917 booleans.
  - kentron issue found on the way: some section edges on B-spline surfaces (FreeShape's threads) are written with OCCT's "same parameter" flag unset, so OCCT's checker rejects their faces until `BRepLib::SameParameter` sets it (the bridge does this). kentron's own checker passes them.
- [ ] Write Parasolid (X_T/X_B).

## Speed (measured 2026-12-07; samply on the 100 slowest corpus pairs, single-threaded)

Where the CPU goes (inclusive): `far::face_data`, the data of every face, computed by `far::prepare` for parts of 64+ faces, 28%. Of that, `sample_pcurve_closely_boxed` takes 24%: 2D B-spline p-curves evaluated one point at a time through `points_along`, 65 points plus up to 6 halving rounds. `split_face_exact` 18% (`interior_point_hinted` 15%), `SegmentGrid::new` 11%, `Bvh::build` 10%, `intersect::sections` 10%, volume 4%, reading 3%. Memory moves and allocation are about 8% of self time.

- [x] **Derived cache clears too eagerly.** Fixed 2026-12-07. `topology/derived.rs` dropped every value when it reached 1 << 18. The cache now keeps two generations of up to 1 << 20 values each: when the young generation fills, it becomes the old one, and a value used from the old one moves back to young, so what is in use stays. On the 100 slowest corpus pairs, 3 passes on the same loaded parts take 17.3, 8.75 and 8.71 s, against 17.2, 16.6 and 16.8 s before (1.9× on repeats). Peak memory rises from 3.37 to 4.09 GB. Two generations of 1 << 18 gave no gain: this benchmark's working set is larger. Robot results are unchanged.
- [ ] Pipeline: keep parts loaded across pairs (robot, first 400 box pairs: 5.72 s fresh against 3.83 s kept, identical results). This compounds with the item above.
- [ ] Pipeline: 2731 of the robot's 3320 box-overlapping pairs do not overlap, and take 21.7 of kentron's 33 s. A cheap test that rules pairs apart would save most of that. `distance_within` is not one: on these pairs it took over 10 minutes.
- [ ] `Curve2::points_along` for B-splines evaluates each parameter on its own (span search each time). Sorted parameters could walk the spans, or evaluate a span's polynomial for all of its parameters. This is where SIMD (NEON, two f64 lanes) could also help. Expected gain is small overall (about 5–10%) until the cache fix lands.
- [ ] Threads: within a pair, about 1.6 of 6 threads are busy. With 6 pair processes in parallel, `RAYON_NUM_THREADS=1` took 17.7 s against 16.3 s by default, using 104 s of CPU instead of 132 s.

## Not bugs

- Clearance (1168, 1217): kentron reports 3.1749999999999545 and OCCT reports nothing within the cutoff. The nearest faces are parallel planes exactly 3.175 mm (1/8 in) apart, which is the cutoff itself. Unlimited OCCT gives 3.1750000000000114. The two kernels round the same tie to opposite sides of the cutoff.
- Full-benchmark volume differences such as (25,37) 139.98 vs 158.3 and (214,215), (248,253), (237,243) 759.835 vs 767.352 come from OCCT's default volume integration. The benchmark's OCCT path uses it; the corpus truth uses adaptive integration. Against OCCT adaptive, kentron matches: 139.979 vs 139.978, and 759.8355 vs 759.8355. Where the two booleans really differ, sampling referees them. In 1182_1206, 277_278 and 43_98 OCCT misses an overlap: sampled 0.212 ± 0.004, 63.9 ± 1.4 and 7.99 ± 0.05; kentron 0.201, 62.35 and 8.03. In 522_587, both 21.139 (kentron) and 20.868 (OCCT) lie within the sampled 21.04 ± 0.43.
- Clearance (1234, 1268): kentron 0, OCCT 0.0075. The gap is smaller than the 0.0078 tolerance of the gear-tooth edge, so both answers are within the model's accuracy.
- Distance between nested solids is 0 in OCCT too. For the boundary gap, measure between face compounds, as occreview's `dist_below` does.

## Log

- 2026-12-07: **Snapping tolerant section ends in UV** (`split.rs` `snap_tolerant_ends`).
  - On a face with tolerant edges, a section joined to a boundary vertex within tolerance still ended about 0.0017 away from the boundary's node in UV. `split_face_exact` then left the arc dangling and the face whole.
  - Section-arc ends are now moved onto the boundary node of the same vertex, when the two surface points are within 2 × drift.
  - Fixed 979_1004, 35_82, 428_589, 1024_1052, 996_1028 and 1235_1352. Corpus went from 1054 to 1060.
- 2026-12-07: **Region joins checked against every face a piece lies on** (`clean_components`). Before, only the first face was checked. No change on the corpus; kept because it is correct along edges of the other operand.
- 2026-12-07: **Tolerant crossing side test** (`intersect.rs` `section_points`).
  - A crossing kept within tolerance is tested by midpoints toward its neighbours. The neighbours used to be only the exact points, which may be far away; they are now all crossings, wrapping around a closed section.
  - A coaxial cylinder/cone section on a toothed sprocket chamfer lost 4 of 15 crossings. Its section now matches OCCT: 25.8045 mm and 8 edges.
  - Fixed the 385_615 group and 610_619. Corpus went from 1060 to 1064, with 0 refusals and 0 missed interferences.
- 2026-12-07: **Duplicate paves from `join_dangling_ends`.**
  - Renaming a merged vertex could leave one edge with two paves of the same vertex, about 1e-6 apart. The tiny loop piece between them tied with its neighbours in angle, and the face split dropped the section.
  - A renamed pave is now dropped when the edge already has that vertex. A kept one moves to the projection of its new vertex, near where it was.
- 2026-12-07: **Crossings of tolerant edges reuse a vertex within tolerance** (`add_crossing`).
  - Where an edge crosses another edge and the face that edge bounds, the two points found were 1.8e-5 apart: one on the face's surface, one on its edge 1.4e-5 off it, inside a 2e-3 tolerance. That left a sliver lens on the coplanar end caps.
  - A crossing now reuses a pave of either edge that lies within the edges' tolerance of the point and of both curves. Where a new vertex is made, the second edge's pave goes to the vertex's projection on that edge.
  - Fixed 101_132 (212.0286 against OCCT's 212.0285; it had refused before) and 924_929 (70.7677 against 70.7676). Corpus went from 1064 to 1066.
  - kentron's own test suite: no new failures.
- 2026-12-07: **Foot grid on close-wound springs** (`geometry/extrema.rs` `turn_samples`, used by `boolean/geom.rs` `grid_steps`).
  - The extension spring in 1019_1046 is a periodic B-spline whose wire winds 11 turns with the turns 0.6 mm apart. The foot grid took 16 samples a turn, about 2 mm apart along the wire. A point's nearest sample was then often on the next turn, so the foot (and the signed distance) was found on the wrong turn.
  - Edge/face contacts of the plate's edges with the spring jumped sign there, and 2 of 6 crossings were lost. The section through the spring's seam stopped short, and 1019_1046 came out at 6.1 against 9.5.
  - Winding surfaces whose turns come close now get enough samples along the turn for two in each gap between one turn and the next (at most 1024).
  - Fixed 1019_1046 (9.5101 against OCCT's 9.5101). The spring/plate section now matches OCCT: 6.13118 mm.
- 2026-12-07: **Section ends split at a vertex** (`split.rs` `join_split_ends`).
  - In 208_235 two sections on the breaker's plane end at one vertex where they meet a shroud edge with tolerance 6.2e-3. Each section ends where it crosses that edge as nearly as the edge is known, so the two ends are 0.03 mm apart. OCCT's section has the same gap.
  - The face split took the two ends as different nodes and dropped both sections, so the face stayed whole.
  - Where only two section ends meet a vertex on a face, they are now joined in (u, v). This applies when they are within 10× the drift of the other operand's faces bearing them, and not across a seam.
  - Fixed 208_235 (0.12675 against OCCT's 0.12623). Corpus went from 1066 to 1068.
- 2026-12-07: **Section ends a hair from where boundary pieces meet** (`split.rs` `snap_to_meeting`).
  - In 368_516 the gear's hex bore is a slip fit on the motor's hex shaft. On a narrow cylinder strip of a gear tooth, two sections end at one vertex of the strip's tolerant edge (tolerance 2.4e-3):
    - one crosses the strip;
    - the other runs beside the edge, 2e-3 mm inside it, within its tolerance.
  - Each section's end was a hair apart in (u, v) from the node where the edge's pieces meet: 5.6e-4 and 3.1e-5. The face split joins a lone end to its vertex's other node only when the vertex has just one other node, so here it dropped both sections. The strip stayed whole and two tooth solids lost a face: 50.8 against 41.4, with an open shell.
  - Joining the ends in the split alone was not enough. The section beside the edge then left the node in exactly the edge piece's direction, so their order round the node, and the regions traced, came down to chance.
  - Such an end now moves onto the one node near it where other arcs meet, and its departure is measured from there.
  - Fixed 368_516 (41.434 against OCCT's 41.414: 15 solids and 115 faces, as OCCT has). Corpus: 1069/1069.
- 2026-12-07: **Open shells found by validity, not volume.** A `KENTRON_ATTEMPTS` trace (not committed) showed 12 corpus pairs running every retry, then returning a first result with open shells. Their volumes were within the band, so the corpus score passed them.
  - **Section ends eased onto off-section vertices** (`intersect.rs` `Section::edge_curve`). Fixes groups B and C: 404/405_506, 522/523/536/537_587, 610/611_619.
    - Where a section's end vertex lies off it, inside a tolerant edge's tolerance, the fitted curve was pinned to the vertex at its last sample. It hooked back past the vertex within the offset, so the departure measured there pointed the wrong way: on a cone face in 522_587 it pointed straight down instead of up and left. The face split then found no regions, and the face was missing from the result.
    - The fit also never settled. Its error near that end stayed about half the offset, so the samples were doubled to the 3072 budget.
    - A section of exact points (a quadrics' branch) is now eased onto its end vertices over a stretch 50 × the offset long, at most half the piece, by a cubic with zero slope at both ends. The stretch's parameters are found by distance from the end, because the parameter may slow almost to a stop there. The fit's error is measured against the eased curve.
    - Marched (traced) sections keep the old pinning, because their fit error is measured against the surfaces.
    - Two first attempts broke kentron tests:
      - Easing all sections over at least a tenth of the chord, with the span taken from the end speed, failed `draw_pipe` g1, g4 and g5 and the fillet test `straight_and_circular_fillets_meet_where_they_cross`. The span clamped to half the piece, and the marched sections there were pulled off their surfaces.
      - Finding the span by distance fixed g1 and g5. Leaving marched sections out fixed the rest.
    - Results: 522_587 gives 20.8658 against OCCT's 20.8676 (it was 21.139 or 20.572 depending on the pair, with open shells); 610_619 gives 605.4373 against 605.4204; 611_619 gives 605.44025 against 605.44028. No other corpus pair changed.
    - These pairs now take 0.02–0.06 s instead of 0.45–0.59 s. Corpus time went from 36.0 s to 31.3 s.
  - **Points of edges lying on both faces** (`intersect.rs` `add_lying_points`). Fixes group A: 324_331/335/337/343.
    - The ends and split points of edges of either face lying on the other are now added to the section's points when within tolerance of it. That tolerance is the edge's own, or the largest among the edges ending at the vertex.
    - In 324_331 a B edge lying on A's plane, e543 (exact), ends at v410, where a B edge with tolerance 7e-3 begins. v410 lies 4.7e-3 off A's plane. The section along that edge ran past v410 over the edge's piece in the face. The two overlapped with no node at v410, and the face split lost the region beside them.
    - The points are added after `section_points`' own search. Added inside it, before its early return for faces with very tolerant edges, they had skipped the tolerant crossings that 872_885 needs; that pair came out empty.
  - Corpus: 1069/1069. Results with problems: 3, against 21 at v0.23. The 12 open-shell results are gone.
