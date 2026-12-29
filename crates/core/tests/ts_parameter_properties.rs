//! Calls through TypeScript parameter properties
//! (`constructor(private repo: Repo)`), the usual form of constructor
//! injection in NestJS and Angular.

use adaptive_codegraph_core::service::Workspace;
use std::collections::BTreeSet;

const REPO: &str = "\
export class Repo { save(n: string) { return n; } }
export class Queue { save(n: string) { return n; } }
export class Cache { save(n: string) { return n; } }
export class Log { save(n: string) { return n; } }
";

const SERVICE: &str = "\
import { Repo, Queue, Cache, Log } from './repo';
function Inject(): any { return () => {}; }

export class Service {
  constructor(
    @Inject() private readonly repo: Repo,
    readonly queue: Queue,
    protected cache?: Cache,
    log: Log,
    private spare = new Queue(),
  ) {
    repo.save('bare parameter');
  }
  save(n: string) { return this.repo.save(n); }
  push(n: string) { return this.queue.save(n); }
  defaulted(n: string) { return this.spare.save(n); }
  keep(n: string) { return this.cache?.save(n); }
  notAField(n: string) { return (this as any).log.save(n); }
}

export class Child extends Service {
  inherited(n: string) { return this.cache?.save(n); }
}
";

fn callers(ws: &Workspace, symbol: &str) -> BTreeSet<String> {
    let found = ws.callers_data(symbol).expect("symbol is found");
    found
        .callers
        .iter()
        .map(|c| c.caller.name.clone())
        .collect()
}

fn check(service_file: &str) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{\"name\":\"x\"}").unwrap();
    std::fs::write(dir.path().join("repo.ts"), REPO).unwrap();
    std::fs::write(dir.path().join(service_file), SERVICE).unwrap();
    let mut ws = Workspace::open(dir.path()).unwrap();
    ws.refresh(true).unwrap();

    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(
        callers(&ws, "Repo::save"),
        names(&["Service::constructor", "Service::save"])
    );
    assert_eq!(
        callers(&ws, "Queue::save"),
        names(&["Service::push", "Service::defaulted"])
    );
    assert_eq!(
        callers(&ws, "Cache::save"),
        names(&["Service::keep", "Child::inherited"])
    );
    // A parameter with no modifier is not a field.
    assert_eq!(callers(&ws, "Log::save"), names(&[]));
}

#[test]
fn typescript_parameter_properties_are_typed_fields() {
    check("service.ts");
}

#[test]
fn tsx_parameter_properties_are_typed_fields() {
    check("service.tsx");
}
