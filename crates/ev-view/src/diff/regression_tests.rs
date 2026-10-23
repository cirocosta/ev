use super::{Kind, MAX_CELLS, order_changes, script};

// the original full table keeps tie-breaking and the whole-input cutoff as an oracle.
fn full_script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(Kind, &'a str)> {
    if a.len() * b.len() > MAX_CELLS {
        let removed = a.iter().map(|l| (Kind::Removed, *l));
        return removed.chain(b.iter().map(|l| (Kind::Added, *l))).collect();
    }
    let width = b.len() + 1;
    let mut common = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * width + j] = if a[i] == b[j] {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push((Kind::Context, a[i]));
            i += 1;
            j += 1;
        } else if j < b.len()
            && (i == a.len() || common[i * width + j + 1] >= common[(i + 1) * width + j])
        {
            out.push((Kind::Added, b[j]));
            j += 1;
        } else {
            out.push((Kind::Removed, a[i]));
            i += 1;
        }
    }
    order_changes(&mut out);
    out
}

#[test]
fn prefix_script_preserves_original_alignment_and_fallback() {
    let alphabet = ["a", "b", "界", "e\u{301}", "", "a"];
    let mut state = 41usize;
    for _ in 0..1000 {
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        let mut a = Vec::new();
        let mut b = Vec::new();
        for _ in 0..next() % 35 {
            a.push(alphabet[next() % alphabet.len()]);
        }
        for _ in 0..next() % 35 {
            b.push(alphabet[next() % alphabet.len()]);
        }
        assert_eq!(script(&a, &b), full_script(&a, &b), "{a:?} -> {b:?}");
    }
    for count in [499, 500, 501] {
        let a = vec!["same"; count];
        let mut b = a.clone();
        b[count - 1] = "changed";
        assert_eq!(script(&a, &b), full_script(&a, &b), "{count} lines");
        if count * count > MAX_CELLS {
            assert!(
                script(&a, &b)
                    .iter()
                    .all(|(kind, _)| *kind != Kind::Context)
            );
        }
    }
}
