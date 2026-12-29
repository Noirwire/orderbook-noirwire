import Lean
import NoirWire

open Lean Elab Command

-- Fails the build if a NoirWire declaration uses a non-standard axiom, or if a name a README
-- table cites is not declared under its full name: the namespace its section states, a dot,
-- and the name. A declaration elsewhere that only ends with the name does not count.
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
  let stated := "Names in this section are in `"
  let mut space : Option String := none
  let mut cited : Array String := #[]
  let mut unplaced : Array String := #[]
  for line in readme.splitOn "\n" do
    if line.startsWith "#" then
      space := none
    if line.startsWith stated then
      space := some (((line.drop stated.length).toString.splitOn "`").headD "")
    if line.startsWith "| `" then
      let cell := ((line.drop 1).toString.splitOn "|").headD ""
      let parts := cell.splitOn "`"
      let mut i := 1
      while i < parts.length do
        match space with
        | some ns => cited := cited.push (ns ++ "." ++ parts[i]!)
        | none => unplaced := unplaced.push parts[i]!
        i := i + 2
  unless unplaced.isEmpty do
    throwError "README names in a section that states no namespace: {unplaced.toList}"
  let declared : Std.HashSet String := decls.foldl (fun set n => set.insert n.toString) {}
  let missing := cited.filter (!declared.contains ·)
  unless missing.isEmpty do
    throwError "README names not declared under their full names: {missing.toList}"
  if decls.size < 50 then
    throwError "audit looks vacuous: only {decls.size} declarations found"
  if cited.size < 10 then
    throwError "README check looks vacuous: only {cited.size} names found"
  logInfo m!"hygiene ok: {decls.size} declarations audited, {cited.size} README names checked"
