use super::{Topology, analyze};

fn assert_dependency_order(edges: &[Vec<usize>], order: &[usize]) {
    assert_eq!(order.len(), edges.len());
    let mut positions = vec![None; edges.len()];
    for (position, &node) in order.iter().enumerate() {
        assert!(positions[node].replace(position).is_none());
    }
    for (node, dependencies) in edges.iter().enumerate() {
        for &dependency in dependencies {
            assert!(positions[dependency].unwrap() < positions[node].unwrap());
        }
    }
}

#[test]
fn empty_graph_has_no_order_cycles_or_levels() {
    assert_eq!(
        analyze(&[]),
        Topology {
            order: vec![],
            cycles: vec![],
            levels: vec![],
        }
    );
}

#[test]
fn diamond_has_dependency_order_and_minimum_root_distances() {
    let mut edges = vec![vec![2, 1, 3], vec![3], vec![3], vec![], vec![2], vec![]];
    let topology = analyze(&edges);
    assert_dependency_order(&edges, &topology.order);
    assert_eq!(topology.levels, [0, 1, 1, 1, 0, 0]);
    assert!(topology.cycles.is_empty());

    edges[0].reverse();
    edges[0].push(2);
    assert_eq!(analyze(&edges), topology);
}

#[test]
fn reports_each_cyclic_component_without_claiming_an_order() {
    let edges = vec![
        vec![1],
        vec![2, 3],
        vec![1, 2],
        vec![4],
        vec![3],
        vec![5],
        vec![5],
        vec![],
    ];
    let topology = analyze(&edges);
    assert!(topology.order.is_empty());
    assert_eq!(topology.cycles, [vec![1, 2], vec![3, 4], vec![5]]);
    assert_eq!(topology.levels, [0, 1, 2, 2, 3, 0, 0, 0]);
}

#[test]
fn all_three_node_graphs_match_the_transitive_closure_oracle() {
    const N: usize = 3;
    for mask in 0..1 << (N * N) {
        let edges: Vec<Vec<usize>> = (0..N)
            .map(|from| {
                (0..N)
                    .filter(|&to| mask & (1 << (from * N + to)) != 0)
                    .collect()
            })
            .collect();
        let mut reachable = [[false; N]; N];
        for (from, dependencies) in edges.iter().enumerate() {
            for &to in dependencies {
                reachable[from][to] = true;
            }
        }
        for via in 0..N {
            let onward = reachable[via];
            for row in &mut reachable {
                if row[via] {
                    for (entry, next) in row.iter_mut().zip(onward) {
                        *entry |= next;
                    }
                }
            }
        }

        let mut expected: Vec<Vec<usize>> = Vec::new();
        for start in 0..N {
            let same_cycle = |other: usize| reachable[start][other] && reachable[other][start];
            if reachable[start][start] && !(0..start).any(same_cycle) {
                expected.push((start..N).filter(|&other| same_cycle(other)).collect());
            }
        }

        let topology = analyze(&edges);
        assert_eq!(topology.cycles, expected, "graph mask {mask:#b}");
        if expected.is_empty() {
            assert_dependency_order(&edges, &topology.order);
        } else {
            assert!(topology.order.is_empty(), "graph mask {mask:#b}");
        }
    }
}

#[test]
fn deep_chain_uses_no_call_stack_recursion() {
    const N: usize = 32_768;
    // The transpose has the deep traversal from 0, while the actual root
    // reaches almost the whole chain via its edge to the last node.
    let mut edges: Vec<Vec<usize>> = (0..N).map(|node| vec![node.saturating_sub(1)]).collect();
    edges[0].clear();
    let dag = analyze(&edges);
    assert_dependency_order(&edges, &dag.order);
    assert!(dag.cycles.is_empty());

    edges[0].push(N - 1);
    let topology = analyze(&edges);
    assert!(topology.order.is_empty());
    assert_eq!(topology.cycles, [(0..N).collect::<Vec<_>>()]);
    assert_eq!(topology.levels[1], N - 1);
}
