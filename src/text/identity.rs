use super::{limit, parser, MAX_MANIFEST_BYTES};
use crate::{check::valid_identifier, Diagnostic, Expr, Snapshot, Stmt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Module,
    Type,
    Function,
    Param,
    Let,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    entries: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: Kind,
    owner: String,
    name: String,
    id: String,
}

type Names = BTreeMap<String, String>;
type Groups = BTreeMap<(String, Kind), Names>;

pub(super) struct Identities {
    groups: Groups,
}

impl Identities {
    pub fn get(&self, owner: &str, kind: Kind, name: &str) -> &str {
        &self.groups[&(owner.into(), kind)][name]
    }
}

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("manifest", "/manifest", message, None)
}

fn scope_duplicate(name: &str) -> Diagnostic {
    Diagnostic::new(
        "duplicate_name",
        "/source",
        format!("duplicate name {name} in namespace"),
        None,
    )
}

fn distinct<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<(), Diagnostic> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(scope_duplicate(name));
        }
    }
    Ok(())
}

fn decode(bytes: &[u8]) -> Result<Groups, Diagnostic> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(limit("manifest exceeds 32 MiB"));
    }
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    if value != serde_json::to_value(&manifest).map_err(|e| invalid(e.to_string()))? {
        return Err(invalid("manifest requires the closed object shapes"));
    }
    if manifest.schema != 1 {
        return Err(invalid("unsupported manifest schema"));
    }
    let mut kinds = BTreeMap::new();
    for entry in &manifest.entries {
        if !valid_identifier(&entry.id) || !valid_identifier(&entry.name) {
            return Err(invalid("invalid ID or name in manifest"));
        }
        if kinds.insert(entry.id.as_str(), entry.kind).is_some() {
            return Err(invalid(format!("duplicate manifest ID {}", entry.id)));
        }
    }
    let mut scopes = BTreeSet::new();
    for entry in &manifest.entries {
        let expected_owner = match entry.kind {
            Kind::Module => None,
            Kind::Type | Kind::Function => Some(Kind::Module),
            Kind::Param | Kind::Let => Some(Kind::Function),
        };
        let valid_owner = if let Some(kind) = expected_owner {
            kinds.get(entry.owner.as_str()) == Some(&kind)
        } else {
            entry.owner.is_empty()
        };
        if !valid_owner {
            return Err(invalid(format!("incorrect owner kind for {}", entry.id)));
        }
        if !scopes.insert((entry.owner.as_str(), entry.name.as_str())) {
            return Err(invalid(format!("duplicate manifest name {}", entry.name)));
        }
    }

    let mut groups = Groups::new();
    for entry in manifest.entries {
        groups
            .entry((entry.owner, entry.kind))
            .or_default()
            .insert(entry.name, entry.id);
    }
    Ok(groups)
}

struct Allocator {
    next: usize,
    previous: Option<Groups>,
    assigned: Groups,
}

impl Allocator {
    fn group<'a>(
        &mut self,
        owner: &str,
        kind: Kind,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), Diagnostic> {
        let names: BTreeSet<_> = names.into_iter().collect();
        let key = (owner.to_owned(), kind);
        let mut assigned = Names::new();
        if let Some(previous) = &mut self.previous {
            let mut remaining = previous.remove(&key).unwrap_or_default();
            let mut unmatched = Vec::new();
            for name in names {
                if let Some(id) = remaining.remove(name) {
                    assigned.insert(name.into(), id);
                } else {
                    unmatched.push(name);
                }
            }
            if remaining.len() == 1 && unmatched.len() == 1 {
                let (_, id) = remaining.into_iter().next().expect("one remaining entry");
                assigned.insert(unmatched[0].into(), id);
            } else if !remaining.is_empty() || !unmatched.is_empty() {
                return Err(invalid(format!(
                    "missing, unused or ambiguous IDs in {kind:?} declarations owned by {owner:?}"
                )));
            }
        } else {
            for name in names {
                self.next += 1;
                assigned.insert(name.into(), format!("id_{}", self.next));
            }
        }
        self.assigned.insert(key, assigned);
        Ok(())
    }
}

pub(super) fn allocate(
    modules: &[parser::Module],
    manifest: Option<&[u8]>,
) -> Result<Identities, Diagnostic> {
    distinct(modules.iter().map(|module| module.name.as_str()))?;
    let mut allocator = Allocator {
        next: 0,
        previous: manifest.map(decode).transpose()?,
        assigned: Groups::new(),
    };
    allocator.group(
        "",
        Kind::Module,
        modules.iter().map(|module| module.name.as_str()),
    )?;

    // Allocate in stable name order independent of declaration order, resolving
    // owner groups before any owned group.
    let mut ordered_modules: Vec<_> = modules.iter().collect();
    ordered_modules.sort_unstable_by_key(|module| module.name.as_str());
    for module in ordered_modules {
        distinct(
            module.types.iter().map(|ty| ty.name.as_str()).chain(
                module
                    .functions
                    .iter()
                    .map(|function| function.name.as_str()),
            ),
        )?;
        let owner = allocator.assigned[&(String::new(), Kind::Module)][&module.name].clone();
        allocator.group(
            &owner,
            Kind::Type,
            module.types.iter().map(|ty| ty.name.as_str()),
        )?;
        allocator.group(
            &owner,
            Kind::Function,
            module
                .functions
                .iter()
                .map(|function| function.name.as_str()),
        )?;
        let mut functions: Vec<_> = module.functions.iter().collect();
        functions.sort_unstable_by_key(|function| function.name.as_str());
        for function in functions {
            let local_names = parser::collect_function_local_names(function);
            distinct(
                function
                    .params
                    .iter()
                    .map(|binding| binding.name.as_str())
                    .chain(local_names.iter().copied()),
            )?;
            let owner_id =
                allocator.assigned[&(owner.clone(), Kind::Function)][&function.name].clone();
            allocator.group(
                &owner_id,
                Kind::Param,
                function.params.iter().map(|binding| binding.name.as_str()),
            )?;
            allocator.group(&owner_id, Kind::Let, local_names)?;
        }
    }
    if allocator.previous.is_some_and(|groups| !groups.is_empty()) {
        return Err(invalid("manifest contains unused entries"));
    }
    Ok(Identities {
        groups: allocator.assigned,
    })
}

pub(super) fn export(snapshot: &Snapshot) -> Result<Vec<u8>, Diagnostic> {
    let program = snapshot.program();
    let mut entries = Vec::new();
    let mut push = |kind, owner: &str, name: &str, id: &str| {
        entries.push(Entry {
            kind,
            owner: owner.into(),
            name: name.into(),
            id: id.into(),
        });
    };
    for module in &program.modules {
        push(Kind::Module, "", &module.name, &module.id);
    }
    for ty in &program.types {
        push(Kind::Type, &ty.module, &ty.name, &ty.id);
    }
    for function in &program.functions {
        push(
            Kind::Function,
            &function.module,
            &function.name,
            &function.id,
        );
        for binding in &function.params {
            push(Kind::Param, &function.id, &binding.name, &binding.id);
        }
        for stmt in &function.body {
            match stmt {
                Stmt::Let { binding, value } => {
                    push(Kind::Let, &function.id, &binding.name, &binding.id);
                    collect_expr_match_bindings(value, &function.id, &mut push);
                }
                Stmt::ForRange {
                    index,
                    start,
                    end,
                    acc,
                    init,
                    step,
                    ..
                } => {
                    push(Kind::Let, &function.id, &index.name, &index.id);
                    push(Kind::Let, &function.id, &acc.name, &acc.id);
                    collect_expr_match_bindings(start, &function.id, &mut push);
                    collect_expr_match_bindings(end, &function.id, &mut push);
                    collect_expr_match_bindings(init, &function.id, &mut push);
                    collect_expr_match_bindings(step, &function.id, &mut push);
                }
                Stmt::Return(expr) => {
                    collect_expr_match_bindings(expr, &function.id, &mut push);
                }
            }
        }
    }
    serde_json::to_vec(&Manifest { schema: 1, entries })
        .map_err(|error| Diagnostic::new("encode", "/manifest", error.to_string(), None))
}

fn collect_expr_match_bindings<'a>(
    root: &'a Expr,
    fn_id: &'a str,
    push: &mut impl FnMut(Kind, &'a str, &'a str, &'a str),
) {
    let mut stack = vec![root];
    while let Some(expr) = stack.pop() {
        match expr {
            Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
            Expr::Binary { left, right, .. }
            | Expr::Index {
                array: left,
                index: right,
            } => {
                stack.push(right);
                stack.push(left);
            }
            Expr::Call { args, .. } | Expr::ArrayLit { items: args, .. } => {
                for arg in args.iter().rev() {
                    stack.push(arg);
                }
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                stack.push(else_branch);
                stack.push(then_branch);
                stack.push(condition);
            }
            Expr::Widen { value, .. }
            | Expr::Convert { value, .. }
            | Expr::Field { record: value, .. } => stack.push(value),
            Expr::RecordLit { fields, .. } => {
                for field in fields.iter().rev() {
                    stack.push(&field.value);
                }
            }
            Expr::Variant {
                payload: Some(p), ..
            } => stack.push(p),
            Expr::Variant { payload: None, .. } => {}
            Expr::Match { scrutinee, arms } => {
                for arm in arms.iter().rev() {
                    if let Some(binding) = &arm.binding {
                        push(Kind::Let, fn_id, &binding.name, &binding.id);
                    }
                    stack.push(&arm.body);
                }
                stack.push(scrutinee);
            }
        }
    }
}
