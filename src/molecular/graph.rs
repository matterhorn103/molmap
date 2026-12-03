// SPDX-FileCopyrightText: 2026 Matthew Milner <matterhorn103@proton.me>
//
// SPDX-License-Identifier: MPL-2.0
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Definition of the data structure that holds the core molecular graph.

use std::collections::HashSet;

use slotmap::{SecondaryMap, SlotMap};

use crate::{
    algorithms::traversal::{
        BreadthFirst, Traversal, TraversalOptions, are_connected, count_connected,
    },
    atomic::{AtomMap, Atomic},
    bonding::BondType,
    elements::{Element, Pseudoelement},
    entities::*,
    error::Error,
    traits::{Graph, Map, Stores, StoresMut},
    view::ViewMut,
};

use super::{Molecular, data::*};

/// A map in which the atomic entities and bonds are organized into substituents
/// and molecules.
///
/// The following invariants are promised to hold (in addition to those promised
/// by [`AtomMap`]):
///
/// 1. No collection is ever empty.
///     - Collections are only ever created using methods that add at least one
///       initial member (this would imply that "splitting off" methods are
///       necessary to move fundamentals into a different, new collection).
///     - Collections are cleaned up automatically when emptied.
/// 2. All atomlikes are members of exactly one substituent.
/// 3. All substituents are members of exactly one molecule.
/// 4. Any atomlikes connected by a covalent (or dipolar) bond are members of the
///    same molecule.
///     - Joining two atomlikes that are *not* members of the same molecule causes
///       the parent molecules to be merged.
/// 5. All atomlikes of a substituent are connected by strong bonds.
///     - Bond deletion errors if it would cause fragmentation of a substituent.
/// 6. All substituents (and therefore atomlikes) in a molecule are connected by
///    strong bonds.
///     - If bond deletion causes a molecule to fragment into two disconnected
///       parts, the fragments become separate molecules.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[allow(dead_code)]
pub struct MolMap {
    inner: AtomMap,
    substituents: SlotMap<SubstituentKey, SubstituentData>,
    molecules: SlotMap<MoleculeKey, MoleculeData>,
    atom_parents: SecondaryMap<AtomKey, Substituent>,
    pseudoatom_parents: SecondaryMap<PseudoatomKey, Substituent>,
    bond_parents: SecondaryMap<BondKey, Option<AnyCollection>>,
    substituent_parents: SecondaryMap<SubstituentKey, Molecule>,
}

/// Constructor methods.
impl MolMap {
    /// Creates a new, empty `MolMap`.
    pub(crate) fn new() -> Self {
        Self {
            inner: AtomMap::new(),
            substituents: SlotMap::with_key(),
            molecules: SlotMap::with_key(),
            atom_parents: SecondaryMap::new(),
            pseudoatom_parents: SecondaryMap::new(),
            bond_parents: SecondaryMap::new(),
            substituent_parents: SecondaryMap::new(),
        }
    }

    /// Creates a new `MolMap` with the specified capacities for each kind of entity.
    #[expect(dead_code)]
    pub(crate) fn with_capacities(
        atoms: usize,
        pseudoatoms: usize,
        bonds: usize,
        substituents: usize,
        molecules: usize,
    ) -> Self {
        Self {
            inner: AtomMap::with_capacities(atoms, pseudoatoms, bonds),
            substituents: SlotMap::with_capacity_and_key(substituents),
            molecules: SlotMap::with_capacity_and_key(molecules),
            atom_parents: SecondaryMap::with_capacity(atoms),
            pseudoatom_parents: SecondaryMap::with_capacity(pseudoatoms),
            bond_parents: SecondaryMap::with_capacity(bonds),
            substituent_parents: SecondaryMap::with_capacity(substituents),
        }
    }
}

/// Methods for entity addition.
#[allow(dead_code)]
impl MolMap {
    /// Adds a substituent to the given molecule with the given atomlike as its centre.
    ///
    /// Note that this method will not fail, even if `centre` is an invalid ID.
    fn add_substituent_with_centre(&mut self, centre: impl Atomlike) -> Substituent {
        self.substituents
            .insert(SubstituentData::with_centre(centre.as_atomlike()))
            .into()
    }

    /// Adds a molecule to the map with the substituent as its child.
    ///
    /// # Panics
    ///
    /// Panics if the substituent does not exist.
    fn add_molecule_with_substituent(&mut self, substituent: Substituent) -> Molecule {
        let mut mol_data = MoleculeData::new();
        mol_data.substituents.insert(substituent);
        self.molecules.insert(MoleculeData::new()).into()
    }

    /// Adds a new molecule to the map containing a single atom.
    ///
    /// Returns the new atom, its parent substituent, and its parent molecule.
    pub(crate) fn add_atomic(&mut self, element: Element) -> (Atom, Substituent, Molecule) {
        // First add everything
        let atom = self.inner.add_atom(element);
        let sub = self.add_substituent_with_centre(atom);
        let mol = self.add_molecule_with_substituent(sub);
        // Using the above methods ensures that children are stored on the data structs
        // appropriately, but we still need to sort out the parents at the graph level
        self.atom_parents.insert(atom.into(), sub);
        self.substituent_parents.insert(sub.into(), mol);
        (atom, sub, mol)
    }

    /// Adds a new molecule to the map containing a single pseudoatom.
    ///
    /// Returns the new pseudoatom, its parent substituent, and its parent molecule.
    pub(crate) fn add_pseudoatomic(
        &mut self,
        pseudoelement: Pseudoelement,
    ) -> (Pseudoatom, Substituent, Molecule) {
        // First add everything
        let pseudoatom = self.inner.add_pseudoatom(pseudoelement);
        let sub = self.add_substituent_with_centre(pseudoatom);
        let mol = self.add_molecule_with_substituent(sub);
        // Using the above methods ensures that children are stored on the data structs
        // appropriately, but we still need to sort out the parents at the graph level
        self.pseudoatom_parents.insert(pseudoatom.into(), sub);
        self.substituent_parents.insert(sub.into(), mol);
        (pseudoatom, sub, mol)
    }

    /// Creates a new bond between two bondable entities without validating them first.
    ///
    /// # Panics
    ///
    /// Panics if either of `start` and `end` are invalid.
    #[expect(unused_variables)]
    pub fn add_bond_unchecked<A, B>(&mut self, bond_type: BondType, start: A, end: B) -> Bond
    where
        A: Bondable,
        B: Bondable,
    {
        // This requires implementation of breadth-first searches/connectedness checks
        todo!()
    }

    /// Creates a new bond between two bondable entities.
    ///
    /// # Errors
    ///
    /// Fails if either of `start` and `end` are invalid.
    pub fn add_bond<A, B>(&mut self, bond_type: BondType, start: A, end: B) -> Result<Bond, Error>
    where
        A: Bondable,
        B: Bondable,
    {
        if !self.contains(start) {
            return Err(Error::InvalidId(start.as_entity()));
        } else if !self.contains(end) {
            return Err(Error::InvalidId(end.as_entity()));
        };
        Ok(self.add_bond_unchecked(bond_type, start, end))
    }

    /// Creates a new single covalent bond between two bondable entities.
    ///
    /// # Errors
    ///
    /// Fails if either of `start` and `end` are invalid.
    pub fn add_single_bond<A, B>(&mut self, start: A, end: B) -> Result<Bond, Error>
    where
        A: Bondable,
        B: Bondable,
    {
        self.add_bond(BondType::Covalent { order: 1.0 }, start, end)
    }

    /// Creates a new double covalent bond between two bondable entities.
    ///
    /// # Errors
    ///
    /// Fails if either of `start` and `end` are invalid.
    pub fn add_double_bond<A, B>(&mut self, start: A, end: B) -> Result<Bond, Error>
    where
        A: Bondable,
        B: Bondable,
    {
        self.add_bond(BondType::Covalent { order: 2.0 }, start, end)
    }
}

/// The sort of collections a bond connects.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum BondContext {
    /// The bond connects the two molecules and does not have a parent.
    Intermolecular,
    /// The bond connects two substituents or bonding systems within a molecule
    /// by their centres and has the same parent molecule.
    Intramolecular,
    /// The bond connects two bondables within a substituent and has the same parent
    /// substituent.
    Intrasubstituent,
}

/// The way in which deletion of a bond is expected to cause fragmentation.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub(crate) struct ExpectedFragmentation {
    pub(crate) bond_context: BondContext,
    pub(crate) molecular: bool,
    pub(crate) substituent: bool,
}

/// The nature of a fragment created by entity deletion, and the identities of the
/// newly created collections.
///
/// Here, "bridge" refers to a bridge in the graph theory sense: the only connecting
/// edge between two sub-graphs, deletion of which disconnects the sub-graphs.
/// Note that this is very different from the usual meaning of a bridge in chemistry,
/// especially in the context of cycles.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum Fragment {
    /// Part of a molecule has been detached to form a new molecule.
    ///
    /// After removal of an intramolecular, intersubstituent bridge bond, a new
    /// molecule has been created containing the newly disconnected substituents. All
    /// member substituents of the new molecule existed already.
    DetachedMultipleSubstituents(Molecule),
    /// One substituent of a molecule has been detached to form a new molecule.
    ///
    /// After removal of an intramolecular, intersubstituent bridge bond, a new
    /// molecule has been created containing the newly disconnected substituent.
    DetachedSingleSubstituent(Molecule),
    /// Part of a substituent has been detached from a molecule along with other
    /// substituents to form a new molecule.
    ///
    /// After removal of a bond within a substituent that was a bridge within both the
    /// substituent and the molecule, a new substituent has been created containing the
    /// newly disconnected members of the split substituent, and put into a newly
    /// created molecule along with all the other newly disconnected substituents.
    SplitSubstituentDetachedMultiple(Substituent, Molecule),
    /// Part of a substituent has been detached from a molecule to form a new molecule.
    ///
    /// After removal of an intrasubstituent bridge bond, a new substituent has been
    /// created containing the newly disconnected members, and put into a newly created
    /// molecule with the new substituent as its only member substituent.
    SplitSubstituentDetachedSingle(Substituent, Molecule),
    /// Part of a substituent has been split into a new substituent without the creation
    /// of a new molecule.
    ///
    /// The bond was a bridge within its substituent, but not with respect to the wider
    /// molecule. After its removal, a new substituent has been created containing the
    /// newly disconnected members of the split substituent, and put into the same
    /// source molecule.
    SplitSubstituent(Substituent),
}

/// Specifies whether an operation on a map should proceed if to do so would cause
/// a substituent or molecule to fragment.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub(crate) enum FragmentationPolicy {
    /// An error should not be raised regardless of whether the operation would result
    /// in fragmentation.
    Allow,
    /// An error should be raised if the operation would *not* result in fragmentation.
    Expect,
    /// An error should be raised if the operation would result in fragmentation.
    Forbid,
}

/// The result of an attempted deletion, including the way in which fragmentation
/// occurred (or didn't).
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub(crate) enum DeletionResult {
    /// Nothing happened because the entity in question is not currently in the map.
    NotInMap,
    /// The deletion did not occur because it was forbidden by the
    /// [`FragmentationPolicy`].
    Forbidden,
    /// The deletion was successful. No fragmentation occurred.
    Success,
    /// The deletion was successful. Fragmentation occurred as a result, and the listed
    /// fragments were created during the process.
    Fragmented(Vec<Fragment>),
}

/// Methods for entity removal.
impl MolMap {
    /// Gets the context of a bond.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::InvalidId`] if the bond is not in the map.
    pub(crate) fn bond_context(&self, bond: Bond) -> Result<BondContext, Error> {
        match self
            .bond_parents
            .get(bond.to_key())
            .ok_or(Error::InvalidId(bond.into()))?
        {
            Some(collection) => match collection.resolve() {
                ResolvedCollection::Substituent(_) => Ok(BondContext::Intrasubstituent),
                ResolvedCollection::Molecule(_) => Ok(BondContext::Intramolecular),
            },
            None => Ok(BondContext::Intermolecular),
        }
    }

    /// Determines whether a bond is a bridge (in the graph theory sense) in the given context.
    ///
    /// This is infallible – returns `false` if the bond is not in the map.
    ///
    /// Here, "bridge" refers to a bridge in the graph theory sense: the only connecting
    /// edge between two sub-graphs, deletion of which disconnects the sub-graphs.
    /// Note that this is very different from the usual meaning of a bridge in chemistry,
    /// especially in the context of cycles.
    ///
    /// The context is required as a bond can be a bridge with respect to one type of
    /// collection but not another.
    /// For example, it might be the only edge between two halves of a substituent, but if
    /// both halves have connections to the rest of the molecule, it is part of a cycle on
    /// the molecule level and not a bridge.
    pub(crate) fn bond_is_bridge(&self, bond: Bond, context: BondContext) -> bool {
        let mut deny_edges: Vec<Bond> = match context {
            BondContext::Intermolecular => {
                // Consider all edges (except the bond itself)
                Vec::new()
            }
            BondContext::Intramolecular => {
                // Don't consider intermolecular bonds
                self.bond_parents
                    .iter()
                    .filter(|x| x.1.is_none())
                    .filter_map(|x| Some(Bond::from_key(x.0)))
                    .collect()
            }
            BondContext::Intrasubstituent => {
                // Don't consider intermolecular bonds or intramolecular, intersubstituent bonds
                self.bond_parents
                    .iter()
                    .filter(|x| x.1.is_none() || x.1.unwrap().kind() == EntityKind::Substituent)
                    .filter_map(|x| Some(Bond::from_key(x.0)))
                    .collect()
            }
        };
        // Don't traverse the bond itself
        deny_edges.push(bond);
        let Some(bond_data) = self.data(bond) else {
            return false;
        };
        let [start, end] = bond_data.partners().map(|p| match p.resolve_bondable() {
            ResolvedBondable::Atom(atom) => atom.as_atomlike(),
            ResolvedBondable::Pseudoatom(pseudoatom) => pseudoatom.as_atomlike(),
        });
        !are_connected(
            self,
            start,
            end,
            Some(TraversalOptions { deny_edges, ..Default::default()}),
        ).expect("Bonding partners should never be the same and must be in the map if listed as bonding partners")
    }

    /// Ascertains the way in which deletion of a bond is expected to cause fragmentation.
    ///
    /// This is infallible – returns `None` if the bond is not in the map.
    pub(crate) fn expected_fragmentation(&self, bond: Bond) -> Option<ExpectedFragmentation> {
        // Simultaneously confirms that the bond is in the map
        let bond_data = self.data(bond)?;
        // If the bond is not a strong bond it can't be a bridge and therefore its deletion
        // can't cause fragmentation
        if bond_data.bond_type.is_strong() {
            return None;
        };
        let context = self.bond_context(bond).ok()?;
        match context {
            BondContext::Intermolecular => {
                // Deleting an intermolecular bond will never cause fragmentation
                return None;
            }
            BondContext::Intramolecular => {
                let is_bridge = self.bond_is_bridge(bond, context);
                return Some(ExpectedFragmentation {
                    bond_context: context,
                    molecular: is_bridge,
                    substituent: false,
                });
            }
            BondContext::Intrasubstituent => {
                // Could be bridging wrt the substituent but not the wider molecule
                let is_molecular_bridge = self.bond_is_bridge(bond, BondContext::Intramolecular);
                let is_substituent_bridge =
                    self.bond_is_bridge(bond, BondContext::Intrasubstituent);
                return Some(ExpectedFragmentation {
                    bond_context: context,
                    molecular: is_molecular_bridge,
                    substituent: is_substituent_bridge,
                });
            }
        }
    }

    /// Removes an atomlike from the map, as well as any bonds to it.
    ///
    /// If the atomlike is not in the map, or if deleting the atomlike would break the
    /// specified fragmentation policy, nothing changes.
    pub(crate) fn delete_atomlike(
        &mut self,
        atomlike: impl Atomlike,
        policy: FragmentationPolicy,
    ) -> DeletionResult {
        if !self.contains(atomlike) {
            return DeletionResult::NotInMap;
        }
        // Make sure we always remove bonds first
        let bonds = match atomlike.resolve_atomlike() {
            ResolvedAtomlike::Atom(atom) => self.data(atom).unwrap().bonds.clone(),
            ResolvedAtomlike::Pseudoatom(pseudoatom) => {
                self.data(pseudoatom).unwrap().bonds.clone()
            }
        };
        // Check in advance if removing any would cause fragmentation, as we don't want
        // to have to stop after deleting some already
        if bonds
            .iter()
            .any(|b| self.expected_fragmentation(*b).is_some())
        {
            match policy {
                FragmentationPolicy::Allow | FragmentationPolicy::Expect => (),
                FragmentationPolicy::Forbid => return DeletionResult::Forbidden,
            }
        } else {
            // No fragmentation will result
            // If the caller _expected_ a fragmentation, this is a problem!
            match policy {
                FragmentationPolicy::Allow | FragmentationPolicy::Forbid => (),
                FragmentationPolicy::Expect => return DeletionResult::Forbidden,
            }
        }
        // Collect any fragments that result from deleting the bonds
        // If none occur, that's fine, it will never allocate
        let mut fragments: Vec<Fragment> = Vec::new();
        for bond in bonds {
            match self.delete_bond(bond, policy) {
                DeletionResult::NotInMap => {
                    panic!("An atomlike should never list a bond that doesn't exist")
                }
                DeletionResult::Forbidden => {
                    unreachable!("We already confirmed this will not occur")
                }
                DeletionResult::Success => (),
                DeletionResult::Fragmented(mut new_fragments) => {
                    fragments.append(&mut new_fragments)
                }
            }
        }
        // Remove from its substituent
        let sub = match atomlike.resolve_atomlike() {
            ResolvedAtomlike::Atom(atom) => self
                .atom_parents
                .remove(atom.to_key())
                .expect("An atom must be a member of a substituent for the duration of its existence"),
            ResolvedAtomlike::Pseudoatom(pseudoatom) => self
                .pseudoatom_parents
                .remove(pseudoatom.to_key())
                .expect("A pseudoatom must be a member of a substituent for the duration of its existence"),
        };
        let sub_data = self
            .data_mut(sub)
            .expect("A fundamental's parent should exist at least as long as it does");
        let pos = sub_data
            .atomlikes
            .iter()
            .position(|&x| x == atomlike.as_atomlike())
            .expect("Parent-child relationship should always be correctly stored in both places");
        sub_data.atomlikes.remove(pos);
        if pos < sub_data.centres {
            // Atom was one of the centres so update centre count
            sub_data.centres -= 1;
        }
        if sub_data.atomlikes.is_empty() || sub_data.centres == 0 {
            // Substituent is either empty or centreless and must be deleted
            self.delete_substituent(sub);
        }
        // Finally remove the atom itself
        match atomlike.resolve_atomlike() {
            ResolvedAtomlike::Atom(atom) => self.inner.delete_atom(atom),
            ResolvedAtomlike::Pseudoatom(pseudoatom) => self.inner.delete_pseudoatom(pseudoatom),
        };
        if fragments.is_empty() {
            DeletionResult::Success
        } else {
            DeletionResult::Fragmented(fragments)
        }
    }

    /// Removes a bond from the map (but not its bonding partners).
    ///
    /// If the bond is not in the map, or if deleting the bond would break the specified
    /// fragmentation policy, nothing changes.
    ///
    /// # Panics
    ///
    /// Panics if either of the bond's bonding partners does not exist (which
    /// should never be the case – bonds are last in, first out).
    #[expect(unused_variables)]
    pub(crate) fn delete_bond(
        &mut self,
        bond: Bond,
        policy: FragmentationPolicy,
    ) -> DeletionResult {
        if !self.contains(bond) {
            return DeletionResult::NotInMap;
        }
        // Check in advance if removing would cause fragmentation, as we don't want
        // to have to stop after deleting half the references to the bond already
        let expected_frag = self.expected_fragmentation(bond);
        if expected_frag.is_some() {
            match policy {
                FragmentationPolicy::Allow | FragmentationPolicy::Expect => (),
                FragmentationPolicy::Forbid => return DeletionResult::Forbidden,
            }
        } else {
            // No fragmentation will result
            // If the caller _expected_ a fragmentation, this is a problem!
            match policy {
                FragmentationPolicy::Allow | FragmentationPolicy::Forbid => (),
                FragmentationPolicy::Expect => return DeletionResult::Forbidden,
            }
        }
        // Get the data prior to deletion
        let former_parent = self
            .bond_parents
            .remove(bond.to_key())
            .expect("We know the bond exists"); // Though it might not have had a parent, in which case we get out None
        let bond_data = self.data(bond).expect("We know the bond exists");
        let [start, end] = bond_data.partners().map(|p| match p.resolve_bondable() {
            ResolvedBondable::Atom(atom) => atom.as_atomlike(),
            ResolvedBondable::Pseudoatom(pseudoatom) => pseudoatom.as_atomlike(),
        });
        // We delete the bond in all cases, it's the subsequent cleanup that differs
        self.inner.delete_bond(bond);
        // In the easy case there is no fragmentation and so nothing further to do
        let Some(planned_frag) = expected_frag else {
            return DeletionResult::Success;
        };
        // Now we know we're definitely fragmenting, and the bond therefore definitely
        // had a parent
        let former_parent: AnyCollection =
            former_parent.expect("Wouldn't be fragmenting if the bond was intermolecular");
        // Ideally we would work out which end of the bond is the smaller fragment
        // and reassign those entities, but keep it simple for now
        let opts = if planned_frag.molecular {
            // Don't want to reassign anything outside of the molecule
            TraversalOptions {
                deny_edges: self
                    .bond_parents
                    .iter()
                    .filter(|x| x.1.is_none())
                    .filter_map(|x| Some(Bond::from_key(x.0)))
                    .collect(),
                ..Default::default()
            }
        } else {
            // Don't want to reassign anything outside of the substituent
            TraversalOptions {
                allow_edges: self
                    .bond_parents
                    .iter()
                    .filter(|x| x.1.unwrap() == former_parent)
                    .filter_map(|x| Some(Bond::from_key(x.0)))
                    .collect(),
                ..Default::default()
            }
        };
        let mut traversal = Traversal::with_options(self, end, BreadthFirst, opts).unwrap();
        traversal.exhaust();
        // Have to allocate so that we can mutate the map while iterating
        let to_reassign = traversal.history(); // All visited nodes and explored edges
        // Keep track of how many substituents are affected
        let mut affected_subs: HashSet<Substituent> = HashSet::new();
        // First reassign any split off members of a split substituent
        let new_sub = if planned_frag.substituent {
            let old_sub: Substituent = former_parent.downcast().expect(
                "Substituent fragmentation would only occur if the bond was intrasubstituent",
            );
            // Make the node with the broken bond the first centre
            let new_sub_data = SubstituentData::with_centre(end);
            let new_sub: Substituent = self.substituents.insert(new_sub_data).into();
            affected_subs.insert(new_sub);
            // Re-assign atomlikes
            for a in to_reassign.0 {
                if self
                    .parent_substituent(a.as_fundamental())
                    .expect("Atomlikes must belong to a substituent")
                    == old_sub
                {
                    match a.resolve() {
                        ResolvedAtomlike::Atom(atom) => {
                            self.atom_parents.insert(atom.to_key(), new_sub)
                        }
                        ResolvedAtomlike::Pseudoatom(pseudoatom) => {
                            self.pseudoatom_parents.insert(pseudoatom.to_key(), new_sub)
                        }
                    };
                    self.data_mut(new_sub).unwrap().atomlikes.push(a);
                }
            }
            // Re-assign bonds
            for b in to_reassign.1 {
                // Only if they were also intrasubstituent
                if let Some(sub) = self.parent_substituent(b.as_fundamental()) {
                    // Only if they were within the same, split substituent
                    if sub == old_sub {
                        self.bond_parents
                            .insert(b.to_key(), Some(new_sub.as_collection()));
                    }
                    self.data_mut(new_sub).unwrap().bonds.push(b);
                }
            }
            Some(new_sub)
        } else {
            None
        };
        let new_mol = if planned_frag.molecular {
            let old_mol: Molecule = match former_parent.resolve() {
                ResolvedCollection::Substituent(substituent) => self
                    .substituent_parents
                    .get(substituent.to_key())
                    .unwrap()
                    .to_owned(),
                ResolvedCollection::Molecule(molecule) => molecule,
            };
            let new_mol_data = MoleculeData::new();
            let new_mol: Molecule = self.molecules.insert(new_mol_data).into();
            // Re-assign atomlikes' substituents
            for a in to_reassign.0 {
                let sub = self
                    .parent_substituent(a.as_fundamental())
                    .expect("Atomlikes must belong to a substituent");
                affected_subs.insert(sub);
                self.substituent_parents.insert(sub.to_key(), new_mol);
                self.data_mut(new_mol).unwrap().substituents.insert(sub);
            }
            // Re-assign bonds and bonds' substituents
            for b in to_reassign.1 {
                let parent = self
                    .bond_parents
                    .get(b.to_key())
                    .unwrap()
                    .expect("Shouldn't traverse any intermolecular bonds");
                match parent.resolve() {
                    ResolvedCollection::Substituent(sub) => {
                        affected_subs.insert(sub);
                        // Bond is intrasubstituent, so re-assign the parent substituent
                        self.substituent_parents.insert(sub.to_key(), new_mol);
                        self.data_mut(new_mol).unwrap().substituents.insert(sub);
                    }
                    ResolvedCollection::Molecule(mol) => {
                        // Bond is intersubstituent and intramolecular, so re-assign the bond itself
                        self.bond_parents
                            .insert(b.to_key(), Some(new_mol.as_collection()));
                        self.data_mut(new_mol).unwrap().bonds.insert(b);
                    }
                }
            }
            Some(new_mol)
        } else {
            None
        };
        // Options for return:
        // DetachedMultipleSubstituents(Molecule): intramol, affected > 1
        // DetachedSingleSubstituent(Molecule): intramol, affected == 1
        // SplitSubstituentDetachedMultiple(Substituent, Molecule): intrasub, affected > 1
        // SplitSubstituentDetachedSingle(Substituent, Molecule): intrasub, affected == 1
        // SplitSubstituent(Substituent): intrasub, affected == 1, no molecular frag
        let frag: Fragment = match planned_frag.bond_context {
            BondContext::Intramolecular => {
                if affected_subs.len() > 1 {
                    Fragment::DetachedMultipleSubstituents(new_mol.unwrap())
                } else {
                    Fragment::DetachedSingleSubstituent(new_mol.unwrap())
                }
            }
            BondContext::Intrasubstituent => {
                if affected_subs.len() > 1 {
                    Fragment::SplitSubstituentDetachedMultiple(new_sub.unwrap(), new_mol.unwrap())
                } else if planned_frag.molecular {
                    Fragment::SplitSubstituentDetachedSingle(new_sub.unwrap(), new_mol.unwrap())
                } else {
                    Fragment::SplitSubstituent(new_sub.unwrap())
                }
            }
            BondContext::Intermolecular => {
                unreachable!("Deletion of intermolecular shouldn't cause fragmentation")
            }
        };
        DeletionResult::Fragmented(vec![frag])
    }

    /// Removes an empty substituent from the map.
    ///
    /// Returns whether the substituent was present in the map.
    ///
    /// # Errors
    ///
    /// Fails ([`Error::Disallowed`]) if the substituent is not actually empty.
    fn cleanup_substituent(&mut self, substituent: Substituent) -> Result<bool, Error> {
        todo!()
    }

    /// Removes a substituent from the map, as well as all of its members.
    ///
    /// Returns whether the substituent was present in the map.
    ///
    /// This is infallible – if the substituent is not in the map, nothing changes.
    #[expect(unused_variables)]
    pub(crate) fn delete_substituent(&mut self, substituent: Substituent) -> bool {
        // if !self.contains(substituent) {
        //     return false;
        // };
        // let members = self.data(substituent).unwrap().members.clone();
        // for member in members {
        //     match member.resolve() {
        //         ResolvedFundamental::Atom(atom) => {
        //             self.delete_atom(atom);
        //         }
        //         ResolvedFundamental::Pseudoatom(pseudoatom) => {
        //             self.delete_pseudoatom(pseudoatom);
        //         }
        //         ResolvedFundamental::Bond(bond) => {
        //             self.delete_bond(bond);
        //         }
        //     }
        // }
        // self.substituents.remove(substituent.into()).is_some()
        todo!()
    }

    /// Removes an empty molecule from the map.
    ///
    /// Returns whether the molecule was present in the map.
    ///
    /// # Errors
    ///
    /// Fails ([`Error::Disallowed`]) if the molecule is not actually empty.
    fn cleanup_molecule(&mut self, molecule: Molecule) -> Result<bool, Error> {
        todo!()
    }

    /// Removes a molecule from the map, as well as all of its members.
    ///
    /// Returns whether the molecule was present in the map.
    ///
    /// This is infallible – if the molecule is not in the map, nothing changes.
    #[expect(unused_variables)]
    pub(crate) fn delete_molecule(&mut self, molecule: Molecule) -> bool {
        // if !self.contains(molecule) {
        //     return false;
        // };
        // let members = self.data(molecule).unwrap().members.clone();
        // for member in members {
        //     match member.resolve() {
        //         ResolvedFundamental::Atom(id) => {
        //             self.delete_atom(id);
        //         }
        //         ResolvedFundamental::Pseudoatom(id) => {
        //             self.delete_pseudoatom(id);
        //         }
        //         ResolvedFundamental::Bond(id) => {
        //             self.delete_bond(id);
        //         }
        //     }
        // }
        // self.molecules.remove(molecule.into()).is_some()
        todo!()
    }
}

/// Methods to query or ascertain membership.
impl MolMap {
    /// Checks if the substituent contains the given fundamental.
    ///
    /// # Errors
    ///
    /// Fails if the substituent does not exist.
    pub(crate) fn substituent_contains(
        &self,
        substituent: Substituent,
        fundamental: impl Fundamental,
    ) -> Result<bool, Error> {
        let sub_data = self
            .data(substituent)
            .ok_or(Error::InvalidId(substituent.into()))?;
        let is_member = match fundamental.resolve_fundamental() {
            ResolvedFundamental::Atom(atom) => sub_data.atomlikes.contains(&atom.as_atomlike()),
            ResolvedFundamental::Pseudoatom(pseudoatom) => {
                sub_data.atomlikes.contains(&pseudoatom.as_atomlike())
            }
            ResolvedFundamental::Bond(bond) => sub_data.bonds.contains(&bond),
        };
        Ok(is_member)
    }

    /// Checks if the molecule contains the given fundamental.
    ///
    /// # Errors
    ///
    /// Fails if the molecule does not exist.
    pub(crate) fn molecule_contains(
        &self,
        molecule: Molecule,
        fundamental: impl Fundamental,
    ) -> Result<bool, Error> {
        let mol_data = self
            .data(molecule)
            .ok_or(Error::InvalidId(molecule.into()))?;
        let is_member = match fundamental.resolve_fundamental() {
            ResolvedFundamental::Atom(atom) => mol_data.substituents.iter().any(|sub| {
                self.data(*sub)
                    .expect("Any substituent listed as a member should be valid")
                    .atomlikes
                    .contains(&atom.as_atomlike())
            }),
            ResolvedFundamental::Pseudoatom(pseudoatom) => {
                mol_data.substituents.iter().any(|sub| {
                    self.data(*sub)
                        .expect("Any substituent listed as a member should be valid")
                        .atomlikes
                        .contains(&pseudoatom.as_atomlike())
                })
            }
            ResolvedFundamental::Bond(bond) => {
                mol_data.bonds.contains(&bond)
                    || mol_data.substituents.iter().any(|sub| {
                        self.data(*sub)
                            .expect("Any substituent listed as a member should be valid")
                            .bonds
                            .contains(&bond)
                    })
            }
        };
        Ok(is_member)
    }

    /// Returns an iterator over the IDs of all a substituent's constituent fundamentals.
    ///
    /// # Errors
    ///
    /// Fails if the substituent does not exist.
    pub(crate) fn substituent_members(
        &self,
        substituent: Substituent,
    ) -> Result<impl Iterator<Item = AnyFundamental>, Error> {
        let sub_data = self
            .data(substituent)
            .ok_or(Error::InvalidId(substituent.into()))?;
        let mut members: Vec<AnyFundamental> = sub_data
            .atomlikes
            .iter()
            .map(|x| x.as_fundamental())
            .collect();
        members.extend(sub_data.bonds.iter().map(|x| x.as_fundamental()));
        Ok(members.into_iter())
    }

    /// Returns an iterator over the IDs of all constituent atoms, pseudoatoms, and bonds.
    ///
    /// # Errors
    ///
    /// Fails if the molecule does not exist.
    pub(crate) fn molecule_members(
        &self,
        molecule: Molecule,
    ) -> Result<impl Iterator<Item = AnyFundamental>, Error> {
        let mol_data = self
            .data(molecule)
            .ok_or(Error::InvalidId(molecule.into()))?;
        let mut members: Vec<AnyFundamental> =
            mol_data.bonds.iter().map(|x| x.as_fundamental()).collect();
        for sub in &mol_data.substituents {
            members.extend(
                self.data(*sub)
                    .expect("Any substituent listed as a member should be valid")
                    .atomlikes
                    .iter()
                    .map(|x| x.as_fundamental()),
            );
            members.extend(
                self.data(*sub)
                    .expect("Any substituent listed as a member should be valid")
                    .bonds
                    .iter()
                    .map(|x| x.as_fundamental()),
            );
        }
        Ok(members.into_iter())
    }

    /// Determines the substituent that contains the atom, pseudoatom, or bond, if any.
    pub(crate) fn parent_substituent(&self, fundamental: impl Fundamental) -> Option<Substituent> {
        match fundamental.resolve_fundamental() {
            ResolvedFundamental::Atom(atom) => self.atom_parents.get(atom.to_key()).copied(),
            ResolvedFundamental::Pseudoatom(pseudoatom) => {
                self.pseudoatom_parents.get(pseudoatom.to_key()).copied()
            }
            ResolvedFundamental::Bond(bond) => {
                // Two levels of Option nesting: first is the normal possibility that get
                // might not find anything, the second is because a bond doesn't even have
                // to have a parent if it is intermolecular
                if let Some(Some(parent)) = self.bond_parents.get(bond.to_key()) {
                    match parent.resolve() {
                        ResolvedCollection::Substituent(substituent) => Some(substituent),
                        ResolvedCollection::Molecule(_) => None,
                    }
                } else {
                    None
                }
            }
        }
    }

    /// Determines the molecule that contains the atom, pseudoatom, or bond, if any.
    pub(crate) fn parent_molecule(&self, fundamental: impl Fundamental) -> Option<Molecule> {
        match fundamental.resolve_fundamental() {
            ResolvedFundamental::Atom(_) | ResolvedFundamental::Pseudoatom(_) => self
                .substituent_parents
                .get(self.parent_substituent(fundamental)?.to_key())
                .copied(),
            ResolvedFundamental::Bond(bond) => {
                // Two levels of Option nesting: first is the normal possibility that get
                // might not find anything, the second is because a bond doesn't even have
                // to have a parent if it is intermolecular
                if let Some(Some(parent)) = self.bond_parents.get(bond.to_key()) {
                    match parent.resolve() {
                        ResolvedCollection::Substituent(substituent) => {
                            self.substituent_parents.get(substituent.to_key()).copied()
                        }
                        ResolvedCollection::Molecule(molecule) => Some(molecule),
                    }
                } else {
                    None
                }
            }
        }
    }
}

/// Methods to change collection membership.
impl MolMap {
    // /// Adds an atom, pseudoatom, or bond to a substituent.
    // ///
    // /// Returns whether the fundamental was newly inserted.
    // ///
    // /// If the fundamental is already a member of another substituent, it is removed
    // /// from it before it is inserted into this one.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid, but is unaffected if `fundamental` is
    // /// invalid.
    // pub(crate) fn insert_into_substituent(
    //     &mut self,
    //     substituent: Substituent,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     if let Some(parent) = self.parent_substituent(fundamental) {
    //         if parent == substituent {
    //             // Already a member of this substituent
    //             return false;
    //         } else {
    //             self.remove_from_substituent(parent, fundamental);
    //         }
    //     }
    //     self.insert_into_substituent_unchecked(substituent, fundamental)
    // }

    // /// Adds an atom, pseudoatom, or bond to a substituent.
    // ///
    // /// Returns whether the fundamental was newly inserted.
    // ///
    // /// This method should only ever be used with fundamentals that do not already
    // /// belong to a substituent.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid, but is unaffected if `fundamental` is
    // /// invalid.
    // pub(crate) fn insert_into_substituent_unchecked(
    //     &mut self,
    //     substituent: Substituent,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     let sub = self.substituents.get_mut(substituent.into()).unwrap();
    //     let fund = fundamental.as_fundamental();
    //     // members is just a Vec, so have to manually make sure we don't end up with
    //     // any ID in the substituent twice
    //     if !sub.members.contains(&fund) {
    //         sub.members.push(fund);
    //         true
    //     } else {
    //         false
    //     }
    // }

    // /// Adds an atom, pseudoatom, or bond to a molecule.
    // ///
    // /// Returns whether the fundamental was newly inserted.
    // ///
    // /// If the fundamental is already a member of another molecule, it is removed
    // /// from it before it is inserted into this one.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `molecule` is invalid, but is unaffected if `fundamental` is
    // /// invalid.
    // pub(crate) fn insert_into_molecule(
    //     &mut self,
    //     molecule: Molecule,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     if let Some(parent) = self.parent_molecule(fundamental) {
    //         if parent == molecule {
    //             // Already a member of this molecule
    //             return false;
    //         } else {
    //             self.remove_from_molecule(parent, fundamental);
    //         }
    //     }
    //     self.insert_into_molecule_unchecked(molecule, fundamental)
    // }

    // /// Adds an atom, pseudoatom, or bond to a molecule.
    // ///
    // /// Returns whether the fundamental was newly inserted.
    // ///
    // /// This method should only ever be used with fundamentals that do not already
    // /// belong to a molecule.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `molecule` is invalid, but is unaffected if `fundamental` is
    // /// invalid.
    // pub(crate) fn insert_into_molecule_unchecked(
    //     &mut self,
    //     molecule: Molecule,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     let mol = self.molecules.get_mut(molecule.into()).unwrap();
    //     mol.members.insert(fundamental.as_fundamental())
    // }

    // /// Adds atoms, pseudoatoms, or bonds from an iterator to a substituent.
    // ///
    // /// This method should only ever be used with fundamentals that do not already
    // /// belong to a substituent.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid, but is unaffected if any of the fundamental
    // /// IDs are invalid.
    // #[allow(unused)]
    // pub(crate) fn extend_substituent_unchecked<I, E>(
    //     &mut self,
    //     substituent: Substituent,
    //     fundamentals: I,
    // ) where
    //     I: IntoIterator<Item = E>,
    //     E: Fundamental,
    // {
    //     let sub = self.substituents.get_mut(substituent.into()).unwrap();
    //     sub.members
    //         .extend(fundamentals.into_iter().map(|e| e.as_fundamental()))
    // }

    // /// Adds atoms, pseudoatoms, or bonds from an iterator to a molecule.
    // ///
    // /// This method should only ever be used with fundamentals that do not already
    // /// belong to a molecule.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `molecule` is invalid, but is unaffected if any of the fundamental
    // /// IDs are invalid.
    // #[allow(unused)]
    // pub(crate) fn extend_molecule_unchecked<I, E>(&mut self, molecule: Molecule, fundamentals: I)
    // where
    //     I: IntoIterator<Item = E>,
    //     E: Fundamental,
    // {
    //     let mol = self.molecules.get_mut(molecule.into()).unwrap();
    //     mol.members
    //         .extend(fundamentals.into_iter().map(|e| e.as_fundamental()))
    // }

    // /// Removes an atom, pseudoatom, or bond from a substituent.
    // ///
    // /// Returns whether the fundamental was a member of the substituent.
    // ///
    // /// If the fundamental is an atomlike and is the centre of the substituent,
    // /// the centre is adjusted accordingly; if it is the lone centre, the
    // /// substituent becomes centreless. If it is one of two centres,
    // /// however, the centre remains `SubstituentCentre::Multiple` rather than
    // /// becoming `Single`.
    // ///
    // /// The substituent continues to exist, even if empty, as does the removed
    // /// fundamental.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid.
    // pub(crate) fn remove_from_substituent(
    //     &mut self,
    //     substituent: Substituent,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     let sub = self.substituents.get_mut(substituent.into()).unwrap();
    //     let fund = fundamental.as_fundamental();
    //     if let Some(index) = sub.members.iter().position(|x| *x == fund) {
    //         sub.members.swap_remove(index);
    //     } else {
    //         return false;
    //     }
    //     // If fundamental is an atomlike, we might be removing the centre of the
    //     // substituent (or one of them).
    //     // Is so, adjust the centres of the substituent accordingly
    //     match &mut sub.centre {
    //         SubstituentCentre::None => (),
    //         SubstituentCentre::Single(atomlike) => {
    //             if atomlike.into_inner() == fundamental.into_inner() {
    //                 // No longer has a centre
    //                 sub.centre = SubstituentCentre::None
    //             }
    //         }
    //         SubstituentCentre::Multiple(atomlikes) => {
    //             if let Some(atomlike) = match fundamental.resolve_fundamental() {
    //                 ResolvedFundamental::Bond(_) => None,
    //                 ResolvedFundamental::Atom(atom) => Some(atom.into()),
    //                 ResolvedFundamental::Pseudoatom(pseudoatom) => Some(pseudoatom.into()),
    //             } && let Some(index) = atomlikes.iter().position(|x| *x == atomlike)
    //             {
    //                 // We want to preserve order
    //                 atomlikes.remove(index);
    //             }
    //         }
    //     }
    //     true
    // }

    // /// Removes an atom, pseudoatom, or bond from a molecule.
    // ///
    // /// Returns whether the fundamental was a member of the molecule.
    // ///
    // /// The molecule continues to exist even if empty, as does the removed
    // /// fundamental.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `molecule` is invalid.
    // pub(crate) fn remove_from_molecule(
    //     &mut self,
    //     molecule: Molecule,
    //     fundamental: impl Fundamental,
    // ) -> bool {
    //     let mol = self.molecules.get_mut(molecule.into()).unwrap();
    //     mol.members.remove(&fundamental.as_fundamental())
    // }

    // /// Empties a substituent by removing all its members, returning an iterator over
    // /// the IDs of the former members.
    // ///
    // /// The substituent and all removed fundamentals continue to exist.
    // ///
    // /// After this operation, the substituent will be centreless.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the substituent is not in the map.
    // pub(crate) fn drain_substituent(
    //     &mut self,
    //     substituent: Substituent,
    // ) -> impl Iterator<Item = AnyFundamental> {
    //     let sub = self
    //         .substituents
    //         .get_mut(substituent.into())
    //         .expect("Caller is required to ensure that the substituent is valid");
    //     sub.centre = SubstituentCentre::None;
    //     sub.members.drain(..)
    // }

    // /// Empties a molecule by removing all its members, returning an iterator over
    // /// the IDs of the former members.
    // ///
    // /// The molecule and all removed fundamentals continue to exist.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the molecule is not in the map.
    // pub(crate) fn drain_molecule(
    //     &mut self,
    //     molecule: Molecule,
    // ) -> impl Iterator<Item = AnyFundamental> {
    //     let mol = self
    //         .molecules
    //         .get_mut(molecule.into())
    //         .expect("Caller is required to ensure that the molecule is valid");
    //     mol.members.drain()
    // }

    // /// Empties a substituent by deleting all its members.
    // ///
    // /// The substituent itself continues to exist, and will be centreless.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the substituent is not in the map.
    // pub(crate) fn clear_substituent(&mut self, substituent: Substituent) {
    //     let sub = self
    //         .substituents
    //         .get_mut(substituent.into())
    //         .expect("Caller is required to ensure that the substituent is valid");
    //     sub.centre = SubstituentCentre::None;
    //     let former_members: Vec<AnyFundamental> = std::mem::take(&mut sub.members);
    //     // It's fine to delete in any order as if something isn't in the map any more
    //     // (e.g. because it's a bond and one of its bonding partners was already deleted
    //     // and thus it too was already deleted) then nothing changes when the deletion
    //     // is attempted
    //     for member in former_members {
    //         match member.resolve() {
    //             ResolvedFundamental::Atom(atom) => self.delete_atom(atom),
    //             ResolvedFundamental::Pseudoatom(pseudoatom) => self.delete_pseudoatom(pseudoatom),
    //             ResolvedFundamental::Bond(bond) => self.delete_bond(bond),
    //         };
    //     }
    // }

    // /// Empties a molecule by deleting all its members.
    // ///
    // /// The molecule itself continues to exist.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the molecule is not in the map.
    // pub(crate) fn clear_molecule(&mut self, molecule: Molecule) {
    //     let mol = self
    //         .molecules
    //         .get_mut(molecule.into())
    //         .expect("Caller is required to ensure that the Molecule is valid");
    //     let former_members: Vec<AnyFundamental> = mol.members.drain().collect();
    //     // It's fine to delete in any order as if something isn't in the map any more
    //     // (e.g. because it's a bond and one of its bonding partners was already deleted
    //     // and thus it too was already deleted) then nothing changes when the deletion
    //     // is attempted
    //     for member in former_members {
    //         match member.resolve() {
    //             ResolvedFundamental::Atom(atom) => self.delete_atom(atom),
    //             ResolvedFundamental::Pseudoatom(pseudoatom) => self.delete_pseudoatom(pseudoatom),
    //             ResolvedFundamental::Bond(bond) => self.delete_bond(bond),
    //         };
    //     }
    // }

    // /// Empties a substituent and then removes it from the map, returning the IDs of the
    // /// former members.
    // ///
    // /// All removed fundamentals continue to exist.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the substituent is not in the map.
    // pub(crate) fn dissolve_substituent(
    //     &mut self,
    //     substituent: Substituent,
    // ) -> impl Iterator<Item = AnyFundamental> {
    //     let sub = self
    //         .substituents
    //         .remove(substituent.into())
    //         .expect("Caller is required to ensure that the Molecule is valid");
    //     sub.members.into_iter()
    // }

    // /// Empties a molecule and then removes it from the map, returning the IDs of the
    // /// former members.
    // ///
    // /// All removed fundamentals continue to exist.
    // ///
    // /// # Panics
    // ///
    // /// Panics if the molecule is not in the map.
    // pub(crate) fn dissolve_molecule(
    //     &mut self,
    //     molecule: Molecule,
    // ) -> impl Iterator<Item = AnyFundamental> {
    //     let mol = self
    //         .molecules
    //         .remove(molecule.into())
    //         .expect("Caller is required to ensure that the Molecule is valid");
    //     mol.members.into_iter()
    // }
}

/// Methods relating to substituent centres.
impl MolMap {
    /// Returns details of the centre(s) of a substituent.
    ///
    /// # Errors
    ///
    /// Fails if the substituent does not exist.
    pub(crate) fn substituent_centres(
        &self,
        substituent: Substituent,
    ) -> Result<SubstituentCentre<'_>, Error> {
        let sub_data = self
            .data(substituent)
            .ok_or(Error::InvalidId(substituent.into()))?;
        let centre = match sub_data.centres {
            0 => SubstituentCentre::None,
            1 => SubstituentCentre::Single(
                sub_data
                    .atomlikes
                    .first()
                    .expect("atomlikes.len() should always be >= centres")
                    .to_owned(),
            ),
            2.. => SubstituentCentre::Multiple(&sub_data.atomlikes[..sub_data.centres]),
        };
        Ok(centre)
    }

    // /// Attempts to change the centre of the substituent to the one requested.
    // ///
    // /// # Errors
    // ///
    // /// Fails if the requested centre is not already a member of the substituent,
    // /// or if there are already bonds to the current centre(s).
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid.
    // pub(crate) fn set_substituent_centre(
    //     &mut self,
    //     substituent: Substituent,
    //     new_centre: impl Atomlike,
    // ) -> Result<()> {
    //     // First confirm that the new centre is actually a member of the substituent
    //     let sub_data = self
    //         .data(substituent)
    //         .expect("Caller is required to ensure that the molecule is valid");
    //     if !sub_data
    //         .members
    //         .contains(&new_centre.as_atomlike().as_fundamental())
    //     {
    //         return Err(Membership(
    //             new_centre.as_atomlike().as_fundamental(),
    //         ));
    //     }
    //     // A closure that determines if an atom or pseudoatom has bonds already
    //     let atomlike_has_bonds = |id: AnyAtomlike| -> bool {
    //         let bonds = match id.resolve() {
    //             ResolvedAtomlike::Atom(atom) => {
    //                 &self
    //                     .data(atom)
    //                     .expect("Wouldn't be listed as the centre if it had been removed")
    //                     .bonds
    //             }
    //             ResolvedAtomlike::Pseudoatom(pseudoatom) => {
    //                 &self
    //                     .data(pseudoatom)
    //                     .expect("Wouldn't be listed as the centre if it had been removed")
    //                     .bonds
    //             }
    //         };
    //         !bonds.is_empty()
    //     };
    //     // Check that there aren't already bonds to the current centre
    //     let already_bonded = match &sub_data.centre {
    //         SubstituentCentre::None => false,
    //         SubstituentCentre::Single(atomlike_id) => atomlike_has_bonds(*atomlike_id),
    //         SubstituentCentre::Multiple(atomlike_ids) => {
    //             atomlike_ids.iter().copied().any(atomlike_has_bonds)
    //         }
    //     };
    //     if already_bonded {
    //         Err(Disallowed(String::from(
    //             "Substituent already has at least one bond to its centre(s)",
    //         )))
    //     } else {
    //         self.data_mut(substituent)
    //             .expect("Already validated")
    //             .centre = SubstituentCentre::Single(new_centre.as_atomlike());
    //         Ok(())
    //     }
    // }

    // /// Makes the requested atomlike a centre of the substituent, in addition to any
    // /// already existing centres.
    // ///
    // /// # Errors
    // ///
    // /// Fails if the requested centre is not already a member of the substituent.
    // ///
    // /// # Panics
    // ///
    // /// Panics if `substituent` is invalid.
    // pub(crate) fn add_substituent_centre(
    //     &mut self,
    //     substituent: Substituent,
    //     new_centre: impl Atomlike,
    // ) -> Result<()> {
    //     // First confirm that the new centre is actually a member of the substituent
    //     let sub_data = self
    //         .data_mut(substituent)
    //         .expect("Caller is required to ensure that the molecule is valid");
    //     if !sub_data
    //         .members
    //         .contains(&new_centre.as_atomlike().as_fundamental())
    //     {
    //         return Err(Membership(
    //             new_centre.as_atomlike().as_fundamental(),
    //         ));
    //     }
    //     match &mut sub_data.centre {
    //         SubstituentCentre::None => {
    //             self.data_mut(substituent)
    //                 .expect("Already validated")
    //                 .centre = SubstituentCentre::Single(new_centre.as_atomlike())
    //         }
    //         SubstituentCentre::Single(existing_centre) => {
    //             self.data_mut(substituent)
    //                 .expect("Already validated")
    //                 .centre = SubstituentCentre::Multiple(Box::new(vec![
    //                 *existing_centre,
    //                 new_centre.as_atomlike(),
    //             ]))
    //         }
    //         SubstituentCentre::Multiple(existing_centres) => {
    //             existing_centres.push(new_centre.as_atomlike())
    //         }
    //     }
    //     Ok(())
    // }
}

impl Map for MolMap {
    type Graph = Self;

    fn into_graph(self) -> Self::Graph {
        self
    }

    fn as_graph(&self) -> &Self {
        self
    }

    fn contains<E: Entity>(&self, entity: E) -> bool {
        match entity.resolve_entity() {
            ResolvedEntity::Atom(atom) => self.inner.contains(atom),
            ResolvedEntity::Bond(bond) => self.inner.contains(bond),
            ResolvedEntity::Pseudoatom(pseudoatom) => self.inner.contains(pseudoatom),
            ResolvedEntity::Substituent(substituent) => {
                <MolMap as Stores<Substituent>>::slotmap(self).contains_key(substituent.to_key())
            }
            ResolvedEntity::Molecule(molecule) => {
                <MolMap as Stores<Molecule>>::slotmap(self).contains_key(molecule.to_key())
            }
            #[expect(unreachable_patterns)] // Unreachable for now but will be needed later
            _ => false,
        }
    }
}

impl Graph for MolMap {}

impl Atomic for MolMap {
    fn into_atomic(self) -> AtomMap {
        self.inner
    }

    fn as_atomic(&self) -> &AtomMap {
        &self.inner
    }
}

impl Molecular for MolMap {
    fn into_molecular(self) -> MolMap {
        self
    }

    fn as_molecular(&self) -> &MolMap {
        self
    }
}

impl<E> Stores<E> for MolMap
where
    E: Kind,
    AtomMap: Stores<E>,
{
    fn slotmap(&self) -> &SlotMap<<E>::Key, <E>::Data> {
        self.inner.slotmap()
    }
}

impl<E> StoresMut<E> for MolMap
where
    E: Kind,
    AtomMap: StoresMut<E>,
{
    fn slotmap_mut(&mut self) -> &mut SlotMap<<E>::Key, <E>::Data> {
        self.inner.slotmap_mut()
    }
}

macro_rules! impl_stores {
    ($kind: ident, $attr: ident) => {
        impl Stores<$kind> for MolMap {
            fn slotmap(&self) -> &SlotMap<<$kind as Keyed>::Key, <$kind as Stored>::Data> {
                &self.$attr
            }
        }

        impl StoresMut<$kind> for MolMap {
            fn slotmap_mut(
                &mut self,
            ) -> &mut SlotMap<<$kind as Keyed>::Key, <$kind as Stored>::Data> {
                &mut self.$attr
            }
        }
    };
}
impl_stores!(Substituent, substituents);
impl_stores!(Molecule, molecules);

// --- View methods ---
// Specific to `MolMap`

/// Methods on mutable atom views specific to a [`MolMap`].
impl<'m> ViewMut<'m, MolMap, Atom> {
    /// Removes the atom from the map, as well as any bonds to it.
    ///
    /// Deletion will not proceed if it would cause a substituent or molecule to
    /// fragment into multiple disconnected parts. Should this actually be the expected
    /// and desired result, use [`delete_with_fragmentation`] instead.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the atom would result in
    /// fragmentation of a substituent or molecule.
    pub fn delete(self) -> Result<(), Error> {
        match self
            .map
            .delete_atomlike(self.id, FragmentationPolicy::Forbid)
        {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => Ok(()),
            DeletionResult::Fragmented(_) => {
                unreachable!("Deletion caused fragmentation despite FragmentationPolicy::Forbid")
            }
        }
    }

    /// Removes the atom from the map, as well as any bonds to it, resulting in the
    /// creation of at least one new substituent or molecule.
    ///
    /// This is the counterpart of [`delete`], which guards against fragmentation
    /// occurring.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the atom would _not_ result in
    /// fragmentation of a substituent or molecule.
    pub fn delete_with_fragmentation(self) -> Result<Vec<Fragment>, Error> {
        match self
            .map
            .delete_atomlike(self.id, FragmentationPolicy::Expect)
        {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => {
                unreachable!("Deletion caused no fragmentation despite FragmentationPolicy::Expect")
            }
            DeletionResult::Fragmented(new_fragments) => Ok(new_fragments),
        }
    }
}

/// Methods on mutable pseudoatom views specific to a [`MolMap`].
impl<'m> ViewMut<'m, MolMap, Pseudoatom> {
    /// Removes the pseudoatom from the map, as well as any bonds to it.
    ///
    /// Deletion will not proceed if it would cause a substituent or molecule to
    /// fragment into multiple disconnected parts. Should this actually be the expected
    /// and desired result, use [`delete_with_fragmentation`] instead.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the pseudoatom would result in
    /// fragmentation of a substituent or molecule.
    pub fn delete(self) -> Result<(), Error> {
        match self
            .map
            .delete_atomlike(self.id, FragmentationPolicy::Forbid)
        {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => Ok(()),
            DeletionResult::Fragmented(_) => {
                unreachable!("Deletion caused fragmentation despite FragmentationPolicy::Forbid")
            }
        }
    }

    /// Removes the pseudoatom from the map, as well as any bonds to it, resulting in
    /// the creation of at least one new substituent or molecule.
    ///
    /// This is the counterpart of [`delete`], which guards against fragmentation
    /// occurring.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the pseudoatom would _not_
    /// result in fragmentation of a substituent or molecule.
    pub fn delete_with_fragmentation(self) -> Result<Vec<Fragment>, Error> {
        match self
            .map
            .delete_atomlike(self.id, FragmentationPolicy::Expect)
        {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => {
                unreachable!("Deletion caused no fragmentation despite FragmentationPolicy::Expect")
            }
            DeletionResult::Fragmented(new_fragments) => Ok(new_fragments),
        }
    }
}

/// Methods on mutable bond views specific to a [`MolMap`].
impl<'m> ViewMut<'m, MolMap, Bond> {
    /// Removes the bond from the map (but not its bonding partners).
    ///
    /// Deletion will not proceed if it would cause a substituent or molecule to
    /// fragment into multiple disconnected parts. Should this actually be the expected
    /// and desired result, use [`delete_with_fragmentation`] instead.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the bond would result in
    /// fragmentation of a substituent or molecule.
    pub fn delete(self) -> Result<(), Error> {
        match self.map.delete_bond(self.id, FragmentationPolicy::Forbid) {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => Ok(()),
            DeletionResult::Fragmented(_) => {
                unreachable!("Deletion caused fragmentation despite FragmentationPolicy::Forbid")
            }
        }
    }

    /// Removes the bond from the map (but not its bonding partners), resulting in the
    /// creation of at least one new substituent or molecule.
    ///
    /// This is the counterpart of [`delete`], which guards against fragmentation
    /// occurring.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Fragmentation`] if deleting the bond would _not_ result in
    /// fragmentation of a substituent or molecule.
    pub fn delete_with_fragmentation(self) -> Result<Vec<Fragment>, Error> {
        match self.map.delete_bond(self.id, FragmentationPolicy::Expect) {
            DeletionResult::NotInMap => {
                unreachable!("A view guarantees the validity of the corresponding ID")
            }
            DeletionResult::Forbidden => Err(Error::Fragmentation(self.id.into())),
            DeletionResult::Success => {
                unreachable!("Deletion caused no fragmentation despite FragmentationPolicy::Expect")
            }
            DeletionResult::Fragmented(new_fragments) => Ok(new_fragments),
        }
    }
}

/// Methods on mutable substituent views specific to a [`MolMap`].
impl<'m> ViewMut<'m, MolMap, Substituent> {
    /// Removes the substituent from the map, as well as all of its members.
    pub fn delete(self) {
        self.map.delete_substituent(self.id);
    }
}

/// Methods on mutable molecule views specific to a [`MolMap`].
impl<'m> ViewMut<'m, MolMap, Molecule> {
    /// Removes the molecule from the map, as well as all of its members.
    pub fn delete(self) {
        self.map.delete_molecule(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_atomic() {
        let mut m = MolMap::new();
        assert_eq!(m.number_of::<Atom>(), 0);
        let (h1, ..) = m.add_atomic(Element::H);
        assert_eq!(m.number_of::<Atom>(), 1);
        let (c1, ..) = m.add_atomic(Element::C);
        assert_eq!(m.number_of::<Atom>(), 2);
        // Check the atoms can be accessed by their ID, and that the elements are correct
        assert_eq!(m.view(h1).unwrap().element(), Element::H);
        assert_eq!(m.view(c1).unwrap().element(), Element::C);
    }

    #[test]
    fn add_pseudoatomic() {
        let mut m = MolMap::new();
        assert_eq!(m.number_of::<Pseudoatom>(), 0);
        m.add_pseudoatomic(Pseudoelement::Ph);
        assert_eq!(m.number_of::<Pseudoatom>(), 1);
    }

    #[test]
    fn delete_atom() {
        let mut m = MolMap::new();
        let (h1, ..) = m.add_atomic(Element::H);
        let (c1, ..) = m.add_atomic(Element::C);
        assert_eq!(m.number_of::<Atom>(), 2);
        assert_eq!(
            m.delete_atomlike(h1, FragmentationPolicy::Forbid),
            DeletionResult::Success
        );
        assert_eq!(m.number_of::<Atom>(), 1);
        // Make sure the correct one got deleted
        assert!(!m.contains(h1));
        assert!(m.contains(c1));
        // Trying to delete the same atom again shouldn't panic but should return the correct result
        assert_eq!(
            m.delete_atomlike(h1, FragmentationPolicy::Forbid),
            DeletionResult::NotInMap
        );
    }

    #[test]
    fn delete_pseudoatom() {
        let mut m = MolMap::new();
        let (et, ..) = m.add_pseudoatomic(Pseudoelement::Et);
        assert_eq!(m.number_of::<Pseudoatom>(), 1);
        assert_eq!(
            m.delete_atomlike(et, FragmentationPolicy::Forbid),
            DeletionResult::Success
        );
        assert_eq!(m.number_of::<Pseudoatom>(), 0);
    }
}
