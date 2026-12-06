import Lean
import NoirWire

open Lean Elab Command

-- Fails the build if a NoirWire declaration uses a non-standard axiom or a README theorem name is missing.
run_cmd do
  let env ← getEnv
  let allowed : List Name := [`propext, `Classical.choice, `Quot.sound]
  let inPackage (n : Name) : Bool :=
    n.getRoot == `NoirWire ||
    match env.getModuleIdxFor? n with
    | some idx => (env.header.moduleNames[idx.toNat]!).getRoot == `NoirWire
    | none => false
  let decls := env.constants.fold (init := #[]) fun acc n _ =>
    if inPackage n && !n.isInternal then acc.push n else acc
  let mut offenders : Array String := #[]
  for n in decls do
    let axs ← liftCoreM (collectAxioms n)
    let bad := axs.filter (!allowed.contains ·)
    unless bad.isEmpty do
      offenders := offenders.push s!"{n} depends on {bad.toList}"
  unless offenders.isEmpty do
    throwError "axiom audit failed:\n{"\n".intercalate offenders.toList}"
  let readme ← IO.FS.readFile "README.md"
  let mut cited : Array String := #[]
  for line in readme.splitOn "\n" do
    if line.startsWith "| `" then
      let cell := ((line.drop 1).toString.splitOn "|").headD ""
      let parts := cell.splitOn "`"
      let mut i := 1
      while i < parts.length do
        cited := cited.push parts[i]!
        i := i + 2
  let declared := decls.map (·.toString)
  let missing := cited.filter fun s =>
    !declared.any fun d => d == s || d.endsWith ("." ++ s)
  unless missing.isEmpty do
    throwError "README names missing from the environment: {missing.toList}"
  if decls.size < 50 then
    throwError "audit looks vacuous: only {decls.size} declarations found"
  if cited.size < 10 then
    throwError "README check looks vacuous: only {cited.size} names found"
  logInfo m!"hygiene ok: {decls.size} declarations audited, {cited.size} README names checked"
