use std::collections::VecDeque;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Topology {
    pub(super) order: Vec<usize>,
    pub(super) cycles: Vec<Vec<usize>>,
    pub(super) levels: Vec<usize>,
}

pub(super) fn analyze(edges: &[Vec<usize>]) -> Topology {
    let mut dependents = vec![Vec::new(); edges.len()];
    for (node, dependencies) in edges.iter().enumerate() {
        for &dependency in dependencies {
            dependents[dependency].push(node);
        }
    }

    // Kosaraju: a reverse finish order on the transposed graph puts
    // dependencies before dependents and groups the next pass by component.
    // The transposed adjacency lists are built in node order, regardless of
    // the order in which the caller listed a node's dependencies.
    let mut order = finish_order(&dependents);
    order.reverse();
    let mut cycles = cyclic_components(edges, &order);
    cycles.sort_unstable_by_key(|component| component[0]);
    if !cycles.is_empty() {
        order.clear();
    }

    Topology {
        order,
        cycles,
        levels: root_distances(edges),
    }
}

fn finish_order(graph: &[Vec<usize>]) -> Vec<usize> {
    let mut finished = Vec::with_capacity(graph.len());
    let mut seen = vec![false; graph.len()];
    let mut stack = Vec::new();
    for start in 0..graph.len() {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        stack.push((start, graph[start].iter()));
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&next) = next.next() {
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push((next, graph[next].iter()));
                }
            } else {
                finished.push(*node);
                stack.pop();
            }
        }
    }
    finished
}

fn cyclic_components(graph: &[Vec<usize>], order: &[usize]) -> Vec<Vec<usize>> {
    let mut cycles = Vec::new();
    let mut seen = vec![false; graph.len()];
    let mut stack = Vec::new();
    let mut component = Vec::new();
    for &start in order {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        stack.push(start);
        while let Some(node) = stack.pop() {
            component.push(node);
            for &next in &graph[node] {
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push(next);
                }
            }
        }

        if component.len() > 1 || graph[start].contains(&start) {
            component.sort_unstable();
            cycles.push(std::mem::take(&mut component));
        }
        component.clear();
    }
    cycles
}

fn root_distances(edges: &[Vec<usize>]) -> Vec<usize> {
    if edges.is_empty() {
        return Vec::new();
    }

    let mut distances = vec![usize::MAX; edges.len()];
    distances[0] = 0;
    let mut queue = VecDeque::from([0]);
    while let Some(node) = queue.pop_front() {
        for &dependency in &edges[node] {
            if distances[dependency] == usize::MAX {
                distances[dependency] = distances[node] + 1;
                queue.push_back(dependency);
            }
        }
    }
    for distance in &mut distances {
        if *distance == usize::MAX {
            *distance = 0;
        }
    }
    distances
}

#[cfg(test)]
#[path = "related_dependency_topology_tests.rs"]
mod tests;
