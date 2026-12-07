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

Corpus pairs that are still wrong (3 of 1069):

| Pair | kentron | referee | OCCT | Symptom |
|---|---|---|---|---|
| 368_516 | 50.8 | 41.3 ± 1.3 | 41.4 | too much. The gear's hex bore is a slip fit on the motor's hex shaft (1.88e-3 gap, edge tolerance 2.4e-3). A section runs along the tolerant bore edge 568 within its tolerance and leaves a sliver; the face split then drops it. OCCT treats the edge as lying on the shaft face. `contact_from` requires a tolerant edge to weave across the surface, so it rejects this one. Making tolerant boundary edges count in `along_edge_on_both` did not help (50.9). |
| 1019_1046 | 6.1 | 10.1 ± 0.4 | 9.5 | too little: extension spring vs P-0230 |
| 208_235 | 0.078 | 0.132 ± 0.001 | 0.126 | too little (tiny): main breaker vs shroud |

Fixed since beb1bdb (see Log): 385_615, 466_654, 552_654, 979_1004, 35_82, 428_589, 1024_1052, 996_1028, 1235_1352, 610_619, 101_132, 924_929.

Full benchmark at the second commit:
- Interference: kentron's flag agrees with OCCT on 1461/1463 pairs. Both differences are overlaps OCCT misses, confirmed by sampling.
- No errors in 4387 interference jobs.
- Clearance: 480/481 agree.
- Speed: 4.2× OCCT for interference, 3.2× for clearance.

Other open items:
- [ ] Clearance (1168, 1217): kentron gives 3.175 at the cutoff, OCCT gives none within it. Check which is right.
- [ ] Corpus time is 36.7 s, against 33.9 s at v0.23 (it was 43.8 s at beb1bdb). Find what the fixes cost; the `each_region` retry is the main suspect.
- [ ] Volumes: 4 Taiyaki parts fall outside the band against OCCT adaptive, all under 6e-5 relative. Low priority.

## Not bugs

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
