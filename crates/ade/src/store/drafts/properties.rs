use super::*;

const HEADER: &str = "# Merge property\n> Two authors can edit one report.\nstatus: partial\nask: none\nrisk: none\ngaps: none";

#[derive(Clone)]
struct Node {
    id: usize,
    text: String,
}

#[derive(Clone)]
struct Section {
    heading: Node,
    blocks: Vec<Node>,
}

#[derive(Clone)]
struct Model(Vec<Section>);

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

impl Model {
    fn base(rng: &mut Rng) -> Self {
        let mut next = 1;
        Self(
            (0..2 + rng.below(3))
                .map(|section| {
                    let heading = Node {
                        id: next,
                        text: format!("## This is section {section}"),
                    };
                    next += 1;
                    let blocks = (0..1 + rng.below(3))
                        .map(|_| {
                            let id = next;
                            next += 1;
                            let text = if rng.below(3) == 0 {
                                "An intentionally identical paragraph.".into()
                            } else {
                                format!("Original block {id}.")
                            };
                            Node { id, text }
                        })
                        .collect();
                    Section { heading, blocks }
                })
                .collect(),
        )
    }

    fn mutate(&mut self, rng: &mut Rng, tag: usize) {
        for turn in 0..rng.below(8) {
            let a = rng.below(self.0.len());
            let b = rng.below(self.0.len());
            let block_count = self.0[a].blocks.len();
            match rng.below(6) {
                0 if block_count > 0 => {
                    let i = rng.below(block_count);
                    self.0[a].blocks[i].text = format!("Edited paragraph {tag}/{turn}.");
                }
                1 if block_count > 0 => {
                    self.0[a].blocks.remove(rng.below(block_count));
                }
                2 => {
                    let i = rng.below(block_count + 1);
                    let id = tag * 100 + turn;
                    self.0[a].blocks.insert(
                        i,
                        Node {
                            id,
                            text: format!("Inserted paragraph {id}."),
                        },
                    );
                }
                3 if block_count > 0 => {
                    let node = self.0[a].blocks.remove(rng.below(block_count));
                    let at = rng.below(self.0[b].blocks.len() + 1);
                    self.0[b].blocks.insert(at, node);
                }
                4 => self.0.swap(a, b),
                5 => self.0[a].heading.text = format!("## Section revised by {tag} at {turn}"),
                _ => {}
            }
        }
    }

    // The oracle keeps IDs independent of the note text, so duplicate bodies
    // cannot let a dropped or extra unit pass the assertions.
    fn rows(&self) -> Vec<(usize, usize, &str)> {
        let mut rows = vec![(0, 0, HEADER)];
        for section in &self.0 {
            let n = section.heading.id;
            rows.push((n, n, section.heading.text.as_str()));
            rows.extend(section.blocks.iter().map(|b| (b.id, n, b.text.as_str())));
        }
        rows
    }
}

fn source(rows: &[(usize, usize, &str)]) -> String {
    rows.iter()
        .map(|(_, _, text)| format!("{text}\n\n"))
        .collect()
}

fn shape<'a>(rows: &'a [(usize, usize, &str)]) -> impl Iterator<Item = (usize, usize)> + 'a {
    rows.iter().map(|&(id, owner, _)| (id, owner))
}

fn parse_layout(text: &str) -> Document {
    let (doc, ds) = report::parse(text);
    assert!(
        !ds.iter().any(|d| d.level == report::Level::Error),
        "{text:?}"
    );
    doc
}

#[test]
fn planned_merges_preserve_section_identity_and_every_surviving_edit() {
    // Exercise the planner and its rendering with known identities. The CLI
    // regressions separately exercise reconciliation of IDs from actual drafts.
    let mut successes = 0;
    let mut conflicts = 0;
    for seed in 1..=1024 {
        let mut rng = Rng(seed * 0x9e37_79b9);
        let base = Model::base(&mut rng);
        let (mut draft, mut latest) = (base.clone(), base.clone());
        draft.mutate(&mut rng, 1);
        latest.mutate(&mut rng, 2);
        let (b, d, l) = (base.rows(), draft.rows(), latest.rows());
        let docs = [&b, &d, &l].map(|rows| source(rows));
        let mut parsed = docs.each_ref().map(|text| parse_layout(text));
        let stored_id = |id: usize| format!("b-{id:032x}");
        for (block, &(id, _, _)) in parsed[2].blocks_mut().zip(l.iter().filter(|r| r.0 != r.1)) {
            block.id = stored_id(id);
        }
        let units = std::array::from_fn::<_, 3, _>(|i| units(&docs[i], &parsed[i]));
        let index = |rows: &[(usize, usize, &str)]| {
            rows.iter()
                .map(|r| (r.0 < 100).then_some(r.0))
                .collect::<Vec<_>>()
        };
        let [bl, dl, ll] =
            std::array::from_fn(|i| layout(&units[i], index([&b, &d, &l][i]).into_iter()));
        let result = plan(&bl, &dl, &ll);

        let different_structures =
            !shape(&b).eq(shape(&d)) && !shape(&b).eq(shape(&l)) && !shape(&d).eq(shape(&l));
        let expected_order = if shape(&b).eq(shape(&d)) { &l } else { &d };
        let values = |rows: &[(usize, usize, &str)]| {
            rows.iter()
                .map(|&(id, _, text)| (id, text.to_owned()))
                .collect::<HashMap<_, _>>()
        };
        let (bv, dv, lv) = (values(&b), values(&d), values(&l));
        let content_conflict = bv.iter().any(|(id, value)| match (dv.get(id), lv.get(id)) {
            (Some(d), Some(l)) => d != l && d != value && l != value,
            (Some(text), None) | (None, Some(text)) => text != value,
            (None, None) => false,
        });
        if different_structures || content_conflict {
            assert!(
                result.is_err(),
                "seed {seed}: accepted incompatible changes"
            );
            conflicts += 1;
            continue;
        }

        let plan = result.unwrap_or_else(|_| panic!("seed {seed}: rejected compatible changes"));
        let mut seen = HashSet::new();
        let mut expected_source = String::new();
        let mut expected_ids = Vec::new();
        assert_eq!(plan.units.len(), expected_order.len(), "seed {seed}");
        for (selected, &(id, owner, _)) in plan.units.iter().zip(expected_order) {
            let identity = |id| {
                if id < 100 {
                    return Identity::Base(id);
                }
                let (layout, rows) = if dv.contains_key(&id) {
                    (&dl, &d)
                } else {
                    (&ll, &l)
                };
                let index = rows.iter().position(|r| r.0 == id).unwrap();
                layout[index].identity
            };
            assert_eq!(
                selected.slot,
                (identity(id), identity(owner)),
                "seed {seed}"
            );
            assert!(seen.insert(id), "seed {seed}: duplicate identity {id}");
            let edited = [&dv, &lv]
                .into_iter()
                .find_map(|side| side.get(&id).filter(|text| Some(*text) != bv.get(&id)));
            let content = edited.or_else(|| bv.get(&id)).unwrap();
            expected_source.push_str(content);
            expected_source.push_str("\n\n");
            if id != owner {
                expected_ids.push(if lv.contains_key(&id) {
                    stored_id(id)
                } else {
                    String::new()
                });
            }
        }
        for id in dv.keys().filter(|id| lv.contains_key(id)) {
            assert!(seen.contains(id), "seed {seed}: lost kept identity {id}");
        }
        let context = MergeContext {
            base: 1,
            latest: 2,
            ade: "ade",
            id: "fixture",
            recovery: "read --to a new draft",
        };
        let Merge::Ready { source, doc, .. } = render(plan, &context) else {
            panic!("seed {seed}: incompatible rendered boundaries")
        };
        assert_eq!(source, expected_source, "seed {seed}");
        assert!(
            doc.blocks().map(|b| &b.id).eq(&expected_ids),
            "seed {seed}: wrong inherited block IDs"
        );
        successes += 1;
    }
    assert!(
        successes > 100 && conflicts > 100,
        "successes={successes}, conflicts={conflicts}"
    );
}
