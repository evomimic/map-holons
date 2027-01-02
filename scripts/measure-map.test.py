"""Regression cases for source classification and embedded Rust test boundaries."""

import importlib.util
import hashlib
import copy
import json
import subprocess
import sys
from unittest import mock
from pathlib import Path
import shutil
import tempfile
import unittest
import xml.etree.ElementTree as ET

spec = importlib.util.spec_from_file_location('measure_map', Path(__file__).with_name('measure-map.py'))
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)


class MetricsTests(unittest.TestCase):
    def test_historical_archive_is_idempotent_and_refuses_replacement(self):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / 'snapshots/exit.json'
            metrics.write_archive(path, '{"count": 1}\n')
            metrics.write_archive(path, '{"count": 1}\n')
            with self.assertRaises(ValueError):
                metrics.write_archive(path, '{"count": 2}\n')
            self.assertEqual(path.read_text(), '{"count": 1}\n')

    @unittest.skipUnless(shutil.which('cloc'), 'cloc is needed for the counter boundary test')
    def test_source_counter_excludes_test_padding_and_preserves_inputs(self):
        rust = ('// Production documentation\n'
                'fn production() { let s = "/* literal */"; } // trailing comment\n'
                '\n'
                '#[cfg(test)]\nmod tests {\n    // Test documentation\n'
                '    #[test]\n    fn example() { assert!(true); }\n}\n')
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            inputs = {'example.rs': rust, 'duplicate-a.ts': 'const a = 1; // note\n',
                      'duplicate-b.ts': 'const a = 1; // note\n',
                      'documentation.py': '"""Module documentation."""\nx = "# literal"\n'}
            records = []
            for name, content in inputs.items():
                (root / name).write_text(content)
                ranges = [[4, 9]] if name == 'example.rs' else []
                counts = {'authored': 3, 'tests': 6} if ranges else {'authored': len(content.splitlines())}
                records.append({'path': name, 'kind': 'source', 'line_counts': counts,
                                'test_ranges': ranges, 'sha256': hashlib.sha256(content.encode()).hexdigest()})
            provenance = metrics.count_source_lines(records, source_root=root)
            self.assertEqual(provenance['counted_inputs'], 5)
            authored = records[0]['source_counts']['authored']
            self.assertEqual({k: authored[k] for k in ('code', 'comment', 'blank')},
                             {'code': 1, 'comment': 1, 'blank': 1})
            self.assertEqual(records[0]['source_counts']['tests']['blank'], 0)
            for record in records[1:3]:
                self.assertEqual(record['source_counts']['authored']['code'], 1)
            self.assertEqual(records[3]['source_counts']['authored']['comment'], 1)
            for name, content in inputs.items():
                self.assertEqual((root / name).read_text(), content)

    def type_documents(self, extra):
        root = {'key': 'TypeDescriptor', 'extends': None, 'abstract': True,
                'defines_instance_type_kind': False, 'form': 'holon'}
        anchor = {'key': 'Family', 'extends': 'TypeDescriptor', 'abstract': True,
                  'defines_instance_type_kind': True, 'form': 'holon'}
        return [{'scope': 'authored', 'schema': 'Example', 'path': 'example.tdl',
                 'declarations': [root, anchor, *extra]}]

    def test_typekind_uses_nearest_anchor_and_counts_types_once(self):
        documents = self.type_documents([
            {'key': 'Special', 'extends': 'Family', 'abstract': True,
             'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Concrete', 'extends': 'Special', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'OrdinaryInstance', 'extends': None, 'abstract': False,
             'defines_instance_type_kind': True, 'form': 'instance'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(len(result['descriptors']), 4)
        self.assertEqual(result['by_kind']['Special']['authored'],
                         {'total': 2})
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 1)
        self.assertEqual(result['descriptors'][0]['instance_type_kind'], 'Special')

    def test_typekind_is_independent_of_declaration_form_and_name(self):
        documents = self.type_documents([
            {'key': 'LooksLikeProperty', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'instance'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 2)

    def test_value_subkinds_aggregate_by_lineage(self):
        documents = self.type_documents([
            {'key': 'ValueType.TypeDescriptor', 'extends': 'TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'value'},
            {'key': 'EnumKind', 'extends': 'ValueType.TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'enum'},
            {'key': 'Color', 'extends': 'EnumKind', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'enum'},
            {'key': 'ValueTypeLookalike', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'value'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Value types']['authored'], {'total': 3})
        self.assertNotIn('EnumKind', result['by_kind'])
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 2)
        color = next(d for d in result['descriptors'] if d['key'] == 'Color')
        self.assertEqual(color['instance_type_kind'], 'EnumKind')

    def test_holon_subkinds_aggregate_without_test_types_in_authored_total(self):
        documents = self.type_documents([
            {'key': 'HolonType.TypeDescriptor', 'extends': 'TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'DanceKind', 'extends': 'HolonType.TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Dance', 'extends': 'DanceKind', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
        ])
        documents.append({'scope': 'tests', 'schema': 'TestSchema', 'path': 'test.tdl',
                          'declarations': [{'key': 'TestDance', 'extends': 'DanceKind',
                                            'abstract': False, 'defines_instance_type_kind': False,
                                            'form': 'holon'}]})
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Holon types'],
                         {'authored': {'total': 3}, 'tests': {'total': 1}})
        self.assertNotIn('DanceKind', result['by_kind'])

    def test_invalid_lineages_and_anchor_designations_fail(self):
        cases = [
            {'key': 'Bad', 'extends': 'Missing', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Bad', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': 'true', 'form': 'holon'},
            {'key': 'Bad', 'extends': 'TypeDescriptor', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
        ]
        for node in cases:
            with self.subTest(node=node), self.assertRaises(ValueError):
                metrics.type_inventory(self.type_documents([node]))

    def test_literals_comments_and_lifetimes_do_not_end_test_module(self):
        source = '''pub fn production<'a>(x: &'a str) -> &'a str { x }
// #[cfg(test)] mod fake {}
#[cfg(test)]
mod tests {
    /* nested /* } */ comment */
    #[test]
    fn example() {
        let raw = r##"} #[cfg(test)] mod fake {}"##;
        let byte = b'}';
        let quote = "escaped \\\" }";
    }
}
pub fn after() {}
'''
        lines, ranges = metrics.rust_test_lines(source)
        self.assertEqual(ranges, [[3, 12]])
        self.assertEqual(lines, set(range(3, 13)))

    def test_standalone_async_test_and_external_module(self):
        source = '''#[cfg(test)]
mod test_support;
pub fn live() {}
#[tokio::test(flavor = "current_thread")]
async fn example() { assert!(true); }
pub fn after() {}
'''
        self.assertEqual(metrics.rust_test_lines(source)[1], [[1, 2], [4, 5]])

    def test_following_attributes_and_raw_multiline_strings(self):
        source = '''#[cfg(test)]
#[allow(dead_code)]
mod checks {
    const VALUE: &str = r#"
} // false ending
"#;
}
pub fn production() {}
'''
        self.assertEqual(metrics.rust_test_lines(source)[1], [[1, 7]])

    def test_mixed_platform_and_test_cfg_stays_authored(self):
        source = '#[cfg(any(target_os = "macos", test))]\nfn platform() {}\n'
        self.assertEqual(metrics.rust_test_lines(source), (set(), []))

    def test_patch_ownership_precedes_test_and_generation(self):
        cat, _ = metrics.category('host/patches/holochain/tests/generated.rs',
                                  '// @generated by upstream', 'source')
        self.assertEqual(cat, 'third_party_patches')

    def test_generated_files_and_mentions_are_distinct(self):
        self.assertEqual(metrics.category('host/ui/types.ts',
                                         '// Auto-generated from Rust', 'source')[0], 'generated')
        self.assertEqual(metrics.category('happ/mod.rs',
                                         '//! Reexports a file which is auto-generated.',
                                         'source')[0], 'authored')
        self.assertEqual(metrics.category('generated/json-imports/test/file.json',
                                         '{}', 'other_text')[0], 'generated')

    def test_test_paths_and_subsystems(self):
        for path in ['schema-src/test/example.tdl', 'host/ui/test-fixtures/value.ts',
                     'shared_crates/core/src/predicate_test_support.rs',
                     'shared_crates/core/src/tests.rs', 'host/crates/client/src/test.rs',
                     'host/crates/runtime/src/prepared_descriptor_fixture.rs',
                     'scripts/test_measure_commit_performance.py',
                     'host/ui/src/dahn/boundaries/test-helpers.ts',
                     'scripts/measure-map.test.py']:
            self.assertEqual(metrics.category(path, '', 'source')[0], 'tests', path)
        self.assertEqual(metrics.subsystem('shared_crates/core/src/tests.rs'), 'shared_crates/core')
        self.assertEqual(metrics.subsystem('host/crates/runtime/src/lib.rs'), 'host/crates/runtime')


class PublicationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.original_root = metrics.ROOT
        patch = mock.patch.object(metrics, 'ROOT', self.root)
        patch.start()
        self.addCleanup(patch.stop)
        self.git('init', '-q')
        self.git('config', 'user.name', 'Metrics test')
        self.git('config', 'user.email', 'metrics@example.invalid')
        (self.root / 'metrics/snapshots').mkdir(parents=True)
        (self.root / 'sample.rs').write_text('pub fn measured() {}\n')
        (self.root / 'metrics/README.md').write_text('# Rules\n\n## Regenerate\nRetain measured facts.\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'Measured input')
        self.source = self.git('rev-parse', 'HEAD')
        self.report = copy.deepcopy(json.loads(
            (self.original_root / 'metrics/snapshots/2026-year-end.json').read_text()))
        self.report['base_commit'] = self.source
        record = copy.deepcopy(self.report['files'][0])
        record.update(path='sample.rs', sha256=hashlib.sha256(
            (self.root / 'sample.rs').read_bytes()).hexdigest())
        self.report['files'] = [record]
        self.archive = self.root / 'metrics/snapshots/2026-year-end.json'
        self.archive.write_text(json.dumps(self.report, sort_keys=True) + '\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'Retained audit')
        self.audit = self.git('rev-parse', 'HEAD')

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, stderr=subprocess.PIPE).decode().strip()

    def test_named_publication_pins_verified_source_and_retained_audit(self):
        pages = metrics.publication_pages(self.report, self.source, self.audit)
        for page in pages.values():
            self.assertIn('/tree/' + self.source, page)
            self.assertIn('/blob/' + self.audit + '/metrics/snapshots/2026-year-end.json', page)
            self.assertNotIn('/blob/main/', page)
            self.assertNotIn('/metrics/scorecard.json)', page)
        (self.root / 'sample.rs').write_text('pub fn newer() {}\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'Advance branch after capture')
        self.assertEqual(pages, metrics.publication_pages(self.report, self.source, self.audit))
        with self.assertRaisesRegex(ValueError, 'hash mismatch'):
            metrics.publication_pages(self.report, 'HEAD', self.audit)

    def test_uncommitted_or_different_audit_is_rejected(self):
        different = copy.deepcopy(self.report)
        different['snapshot_label'] = 'Changed baseline'
        with self.assertRaisesRegex(ValueError, 'audit does not match'):
            metrics.publication_pages(different, self.source, self.audit)
        missing = copy.deepcopy(self.report)
        missing['files'].append({'path': 'uncommitted.rs', 'sha256': '0' * 64})
        with self.assertRaisesRegex(ValueError, 'source missing'):
            metrics.publication_pages(missing, self.source, self.audit)

    def test_republication_preserves_audit_and_measurement_outputs(self):
        saved = self.archive.read_bytes()
        sentinels = ['metrics/scorecard.json', 'metrics/scorecard.md', 'metrics/dashboard.html']
        for name in sentinels:
            (self.root / name).write_text('Keep existing measurement output.\n')
        output = self.root / 'published'
        (output / 'snapshots').mkdir(parents=True)
        (output / 'snapshots/2026-year-end.md').write_text('Old publication link.\n')
        argv = ['measure-map.py', '--from-audit', str(self.archive), '--docs-dir', str(output),
                '--source-revision', self.source, '--audit-revision', self.audit]
        with mock.patch.object(sys, 'argv', argv), mock.patch.object(
                metrics, 'inventory', side_effect=AssertionError('publication must not measure')):
            metrics.main()
            first = {p.relative_to(output): p.read_bytes() for p in output.rglob('*') if p.is_file()}
            metrics.main()
            self.assertEqual(first, {p.relative_to(output): p.read_bytes() for p in output.rglob('*') if p.is_file()})
        self.assertEqual(saved, self.archive.read_bytes())
        for name in sentinels:
            self.assertEqual((self.root / name).read_text(), 'Keep existing measurement output.\n')
        self.assertIn('/tree/' + self.source, (output / 'snapshots/2026-year-end.md').read_text())

    def test_pies_reconcile_with_audit_and_preserve_tiny_root_slice(self):
        assets = metrics.pie_assets(self.report)
        families, owners = metrics.composition_rows(self.report)
        for name, rows in [('types', families), ('code', owners)]:
            svg = ET.fromstring(assets[f'charts/2026-year-end-{name}.svg'])
            total = sum(value for _, value in rows)
            self.assertEqual(int(svg.attrib['data-total']), total)
            self.assertEqual(svg.attrib['data-inventory-sha256'], self.report['inventory_sha256'])
            slices = {element.attrib['data-label']: element for element in svg.iter()
                      if 'data-value' in element.attrib}
            self.assertEqual(set(slices), {label for label, value in rows if value})
            for label, value in rows:
                self.assertEqual(int(slices[label].attrib['data-value']), value)
                self.assertAlmostEqual(float(slices[label].attrib['data-share']), value / total)
                self.assertIn(f'{value:,} · {value / total:.2%}', assets[f'charts/2026-year-end-{name}.svg'])
            self.assertAlmostEqual(sum(float(s.attrib['data-share']) for s in slices.values()), 1)
        svg = ET.fromstring(assets['charts/2026-year-end-types.svg'])
        root = next(e for e in svg.iter() if e.attrib.get('data-label') == 'Descriptor root')
        self.assertEqual(root.attrib['data-value'], '1')
        self.assertAlmostEqual(float(root.attrib['data-share']), 1 / 956)
        # A changed audit changes both the table input and the pie, with no baseline constants.
        changed = copy.deepcopy(self.report)
        changed['totals']['authored']['source_code_lines'] += 100
        self.assertNotEqual(metrics.pie_assets(changed), assets)
        self.assertEqual(metrics.pie_assets(self.report), assets)

    def test_empty_and_single_slice_pies_are_valid(self):
        empty = ET.fromstring(metrics.pie_svg('Empty', [], self.report))
        self.assertEqual(empty.attrib['data-total'], '0')
        single = ET.fromstring(metrics.pie_svg('One', [('A & B', 5)], self.report))
        self.assertEqual(single.find('.//{*}circle').attrib['data-share'], '1.000000000000')
        with self.assertRaises(ValueError):
            metrics.pie_svg('Invalid', [('Negative', -1)], self.report)

    def test_new_snapshot_keeps_history_and_separate_dashboard_assets(self):
        before = self.archive.read_bytes()
        original = metrics.publication_pages(self.report, self.source, self.audit)
        newer = copy.deepcopy(self.report)
        newer.update(snapshot_id='2027-01-02-holochain-072',
                     snapshot_label='Post Holochain 0.7.2', snapshot_date='2027-01-02',
                     period_end='2027-01-02')
        newer['totals']['third_party_patches']['source_code_lines'] = 39730
        path = self.root / 'metrics/snapshots/2027-01-02-holochain-072.json'
        path.write_text(json.dumps(newer, sort_keys=True) + '\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'Retain post-upgrade snapshot')
        audit = self.git('rev-parse', 'HEAD')
        pages = metrics.publication_pages(newer, self.source, audit)
        self.assertIn('snapshots/2026-year-end-dashboard.md', pages['index.md'])
        self.assertIn('snapshots/2027-01-02-holochain-072-dashboard.md', pages['index.md'])
        self.assertNotIn('retrospective', pages['index.md'])
        self.assertIn('-63,930', pages['index.md'])
        archive = pages['snapshots/2027-01-02-holochain-072-dashboard.md']
        self.assertIn('../charts/2027-01-02-holochain-072-code.svg', archive)
        self.assertIn('(2027-01-02-holochain-072.md)', archive)
        self.assertIn('/blob/' + audit, archive)
        self.assertEqual(before, self.archive.read_bytes())
        old = metrics.publication_pages(self.report, self.source, self.audit)
        self.assertEqual(original['snapshots/2026-year-end.md'], old['snapshots/2026-year-end.md'])
        self.assertIn('../charts/2026-year-end-code.svg', old['snapshots/2026-year-end-dashboard.md'])

    def test_different_named_baseline_cannot_replace_canonical_audit(self):
        saved = self.archive.read_bytes()
        altered = self.root / 'altered.json'
        altered.write_text(json.dumps(dict(self.report, snapshot_label='Replacement')))
        argv = ['measure-map.py', '--from-audit', str(altered), '--docs-dir', str(self.root / 'published')]
        with mock.patch.object(sys, 'argv', argv), self.assertRaisesRegex(ValueError, 'immutable snapshot'):
            metrics.main()
        self.assertEqual(saved, self.archive.read_bytes())


if __name__ == '__main__':
    unittest.main()
