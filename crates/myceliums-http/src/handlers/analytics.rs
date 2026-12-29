//! Graph analytics: centrality, community metrics, module coupling and cycles.

use crate::error::{ApiError, ApiQuery, Repo};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Serialize)]
pub(crate) struct CentralityResponse {
    nodes: Vec<CentralityNodeResponse>,
    total_nodes: usize,
    metric: String,
}

#[derive(Serialize)]
struct CentralityNodeResponse {
    uid: String,
    name: String,
    kind: String,
    file: String,
    degree: f64,
    betweenness: f64,
    closeness: f64,
    eigenvector: f64,
}

#[derive(Deserialize)]
pub(crate) struct CentralityParams {
    metric: Option<String>,
    top_n: Option<usize>,
}

/// The centrality measures `metric` may name.
const CENTRALITY_METRICS: [&str; 4] = ["betweenness", "degree", "closeness", "eigenvector"];

pub(crate) async fn get_centrality(
    State(state): State<Arc<AppState>>,
    Path(repo_id): Path<String>,
    ApiQuery(params): ApiQuery<CentralityParams>,
) -> Result<Json<CentralityResponse>, ApiError> {
    // An unknown metric is a mistake to report, not a reason to answer
    // with another one.
    let metric = params.metric.as_deref().unwrap_or("betweenness");
    if !CENTRALITY_METRICS.contains(&metric) {
        return Err(ApiError::bad_request(
            format!("unknown centrality metric {metric:?}"),
            format!("use metric={}", CENTRALITY_METRICS.join(", metric=")),
        ));
    }
    let top_n = params.top_n.unwrap_or(20);
    let repo = Repo::new(&state, &repo_id);
    let graph = state
        .graph
        .graph(&repo_id)
        .await
        .map_err(|e| repo.error(e))?;

    let symbols = graph.symbols().await.map_err(|e| repo.error(e))?;
    let relationships = graph.relationships().await.map_err(|e| repo.error(e))?;

    let centrality = myceliums_core::compute_centrality(relationships.iter());

    let ranked = myceliums_core::most_central(&symbols, &centrality, |of| match metric {
        "degree" => of.degree,
        "closeness" => of.closeness,
        "eigenvector" => of.eigenvector,
        _ => of.betweenness,
    });
    let total_nodes = ranked.len();
    let nodes = ranked
        .into_iter()
        .take(top_n)
        .map(|(symbol, of)| CentralityNodeResponse {
            uid: symbol.uid.clone(),
            name: symbol.name.clone(),
            kind: symbol.kind.to_string(),
            file: symbol.file_path.clone(),
            degree: of.degree,
            betweenness: of.betweenness,
            closeness: of.closeness,
            eigenvector: of.eigenvector,
        })
        .collect();

    Ok(Json(CentralityResponse {
        nodes,
        total_nodes,
        metric: metric.to_string(),
    }))
}

#[derive(Serialize)]
pub(crate) struct CommunityMetricsResponse {
    modularity: f64,
    community_count: usize,
    cohesion: Vec<CohesionEntryResponse>,
    coupling: Vec<CouplingEntryResponse>,
}

#[derive(Serialize)]
struct CohesionEntryResponse {
    community: String,
    density: f64,
}

#[derive(Serialize)]
struct CouplingEntryResponse {
    community_a: String,
    community_b: String,
    edge_count: u32,
}

pub(crate) async fn get_community_metrics(
    State(state): State<Arc<AppState>>,
    Path(repo_id): Path<String>,
) -> Result<Json<CommunityMetricsResponse>, ApiError> {
    let repo = Repo::new(&state, &repo_id);
    let graph = state
        .graph
        .graph(&repo_id)
        .await
        .map_err(|e| repo.error(e))?;

    let symbols = graph.symbols().await.map_err(|e| repo.error(e))?;
    let relationships = graph.relationships().await.map_err(|e| repo.error(e))?;

    let metrics = match myceliums_core::compute_community_metrics(&symbols, &relationships) {
        Ok(m) => m,
        Err(e) => return Err(ApiError::internal("community metrics failed", e, &repo)),
    };

    let mut cohesion: Vec<CohesionEntryResponse> = metrics
        .cohesion
        .into_iter()
        .map(|(community, density)| CohesionEntryResponse { community, density })
        .collect();
    cohesion.sort_by(|a, b| {
        b.density
            .partial_cmp(&a.density)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let coupling: Vec<CouplingEntryResponse> = metrics
        .coupling
        .into_iter()
        .map(|c| CouplingEntryResponse {
            community_a: c.community_a,
            community_b: c.community_b,
            edge_count: c.edge_count,
        })
        .collect();

    Ok(Json(CommunityMetricsResponse {
        modularity: metrics.modularity,
        community_count: metrics.community_count,
        cohesion,
        coupling,
    }))
}

// --- Module Coupling Dashboard ---

#[derive(Serialize)]
pub(crate) struct ModuleCouplingResponse {
    modules: Vec<ModuleCouplingEntry>,
    total_modules: usize,
}

#[derive(Serialize)]
struct ModuleCouplingEntry {
    module_path: String,
    afferent: u32,
    efferent: u32,
    instability: f64,
}

#[derive(Deserialize)]
pub(crate) struct ModuleCouplingParams {
    group_by_dir: Option<bool>,
}

pub(crate) async fn get_module_coupling(
    State(state): State<Arc<AppState>>,
    Path(repo_id): Path<String>,
    ApiQuery(params): ApiQuery<ModuleCouplingParams>,
) -> Result<Json<ModuleCouplingResponse>, ApiError> {
    let repo = Repo::new(&state, &repo_id);
    let graph = state
        .graph
        .graph(&repo_id)
        .await
        .map_err(|e| repo.error(e))?;

    let symbols = graph.symbols().await.map_err(|e| repo.error(e))?;
    let relationships = graph.relationships().await.map_err(|e| repo.error(e))?;
    let group_by_dir = params.group_by_dir.unwrap_or(true);

    let coupling_data =
        myceliums_core::compute_module_coupling(&symbols, &relationships, group_by_dir);

    let total_modules = coupling_data.len();
    let modules: Vec<ModuleCouplingEntry> = coupling_data
        .into_iter()
        .map(|m| ModuleCouplingEntry {
            module_path: m.module_path,
            afferent: m.afferent,
            efferent: m.efferent,
            instability: m.instability,
        })
        .collect();

    Ok(Json(ModuleCouplingResponse {
        modules,
        total_modules,
    }))
}

#[derive(Serialize)]
pub(crate) struct CyclesResponse {
    cycles: Vec<CycleEntryResponse>,
    total_count: usize,
}

#[derive(Serialize)]
struct CycleEntryResponse {
    members: Vec<String>,
    size: usize,
    files: Vec<String>,
}

pub(crate) async fn get_cycles(
    State(state): State<Arc<AppState>>,
    Path(repo_id): Path<String>,
) -> Result<Json<CyclesResponse>, ApiError> {
    let repo = Repo::new(&state, &repo_id);
    let graph = state
        .graph
        .graph(&repo_id)
        .await
        .map_err(|e| repo.error(e))?;

    let symbols = graph.symbols().await.map_err(|e| repo.error(e))?;
    let relationships = graph.relationships().await.map_err(|e| repo.error(e))?;

    let cycles = myceliums_core::detect_cycles(&symbols, &relationships, true, true, 2);

    let total_count = cycles.len();
    let cycle_entries: Vec<CycleEntryResponse> = cycles
        .into_iter()
        .map(|c| CycleEntryResponse {
            members: c.member_names,
            size: c.size,
            files: c.files,
        })
        .collect();

    Ok(Json(CyclesResponse {
        cycles: cycle_entries,
        total_count,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #273: equal scores came in another order with every request.
    #[tokio::test]
    async fn equal_scores_have_one_order() {
        use crate::test_support::{app_state, request, sample_symbol, seed_store, test_data_dir};
        use myceliums_storage::{Relationship, RelationshipKind};
        let data_dir = test_data_dir("centrality_order");
        let _ = std::fs::remove_dir_all(&data_dir);
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut names: Vec<String> = (10..60).map(|i| format!("leaf{i}")).collect();
        let calls: Vec<Relationship> = names
            .iter()
            .map(|leaf| Relationship {
                uid: format!("hub->{leaf}"),
                source_uid: "hub".to_string(),
                target_uid: leaf.clone(),
                kind: RelationshipKind::Calls,
                repo_id: "ties".to_string(),
                metadata: String::new(),
            })
            .collect();
        names.insert(0, "hub".to_string());
        let symbols: Vec<_> = names
            .iter()
            .rev()
            .map(|name| (sample_symbol(name, "ties"), None))
            .collect();
        seed_store(&data_dir, "ties", &symbols, &calls).await;

        let state = app_state(data_dir.clone());
        for metric in CENTRALITY_METRICS {
            let uri = format!("/api/repos/ties/centrality?top_n=100&metric={metric}");
            let (_, _, answer) = request(state.clone(), "GET", &uri, None).await;
            let nodes = answer["nodes"].as_array().unwrap();
            let found: Vec<&str> = nodes.iter().filter_map(|n| n["name"].as_str()).collect();
            assert_eq!(found, names, "{metric}");
        }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn test_centrality_response_structure() {
        let resp = CentralityResponse {
            nodes: vec![CentralityNodeResponse {
                uid: "uid_hub".to_string(),
                name: "hub".to_string(),
                kind: "Function".to_string(),
                file: "src/lib.rs".to_string(),
                degree: 0.8,
                betweenness: 0.5,
                closeness: 0.7,
                eigenvector: 0.3,
            }],
            total_nodes: 50,
            metric: "betweenness".to_string(),
        };

        assert_eq!(resp.nodes.len(), 1);
        assert_eq!(resp.total_nodes, 50);
        assert_eq!(resp.metric, "betweenness");
        assert_eq!(resp.nodes[0].name, "hub");
        assert!((resp.nodes[0].betweenness - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_community_metrics_response_structure() {
        let resp = CommunityMetricsResponse {
            modularity: 0.42,
            community_count: 5,
            cohesion: vec![CohesionEntryResponse {
                community: "core".to_string(),
                density: 0.75,
            }],
            coupling: vec![CouplingEntryResponse {
                community_a: "core".to_string(),
                community_b: "utils".to_string(),
                edge_count: 12,
            }],
        };

        assert!((resp.modularity - 0.42).abs() < f64::EPSILON);
        assert_eq!(resp.community_count, 5);
        assert_eq!(resp.cohesion.len(), 1);
        assert_eq!(resp.cohesion[0].community, "core");
        assert_eq!(resp.coupling[0].edge_count, 12);
    }

    #[test]
    fn test_cycles_response_structure() {
        let resp = CyclesResponse {
            cycles: vec![CycleEntryResponse {
                members: vec!["alpha".to_string(), "beta".to_string()],
                size: 2,
                files: vec!["src/a.rs".to_string()],
            }],
            total_count: 1,
        };

        assert_eq!(resp.total_count, 1);
        assert_eq!(resp.cycles[0].size, 2);
        assert_eq!(resp.cycles[0].members.len(), 2);
        assert_eq!(resp.cycles[0].files.len(), 1);
    }
}
