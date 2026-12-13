export const TABLE_COLLECTION_VISUALIZER_TAG = 'map-table-collection-visualizer';
function formatStaticValue(value) {
    if (value === null) return "n/a";
    const payload = Object.values(value)[0];
    return Array.isArray(payload) ? payload.join(', ') : String(payload);
}
const sortableKinds = new Set(['StringValue', 'IntegerValue', 'BooleanValue']);
function eligible(column) { return sortableKinds.has(column.valueType); }
function compareValues(left, right, direction) {
    // Missing cells remain last even when the value comparison is reversed.
    if (left === null || right === null) return left === right ? 0 : left === null ? 1 : -1;
    const a = Object.values(left)[0], b = Object.values(right)[0];
    const comparison = a < b ? -1 : a > b ? 1 : 0;
    return direction === 'ascending' ? comparison : -comparison;
}
function assertPresentation(presentation) {
    if (presentation.kind === 'scalar' &&
        presentation.columns.length !== 1) {
        throw new Error('A scalar table presentation must contain exactly one column.');
    }
    const rowIds = new Set(presentation.rowIds);
    if (rowIds.size !== presentation.rowIds.length) {
        throw new Error('A table presentation must provide unique row IDs.');
    }
    if (presentation.defaultRowOrder && (presentation.defaultRowOrder.length !== rowIds.size ||
        new Set(presentation.defaultRowOrder).size !== rowIds.size || presentation.defaultRowOrder.some(id => !rowIds.has(id)))) {
        throw new Error('Default row order must be a permutation of row identities.');
    }
    const columnIds = new Set(presentation.columns.map((column) => column.id));
    if (columnIds.size !== presentation.columns.length) {
        throw new Error('A table presentation must provide unique column IDs.');
    }
    for (const column of presentation.columns) {
        if (column.values.length !== presentation.rowIds.length) {
            throw new Error(`Column '${column.id}' has ${column.values.length} values for ${presentation.rowIds.length} rows.`);
        }

    }
}
/** Read-only collection renderer with occurrence-local selection and inspection intent. */
export default class TableCollectionVisualizerElement extends HTMLElement {
    getVisualizerComposition() {
        return [...(this.columnHeadings ?? [])].map(([id, element]) => ({ label: this.presentation.columns.find(column => column.id === id).displayName, element }));
    }
    setColumnValueVisualizerProvider(provider, identityProperty) {
        this.columnValueProvider = provider;
        this.identityProperty = identityProperty;
    }
    async columnPresentations(columns, properties) {
        const generation = this.generation;
        const presentations = new Map();
        if (this.columnValueProvider) for (const column of columns) {
            if (generation !== this.generation) return presentations;
            const property = properties.get(column.id);
            if (property) presentations.set(column.id, await this.columnValueProvider(property, column.displayName));
        }
        return presentations;
    }
    async bindColumnInformation() {
        const generation = this.generation;
        for (const [id, presentation] of this.columnValues) {
            if (generation !== this.generation) return;
            const heading = this.columnHeadings.get(id);
            if (heading) await presentation.bindInformation(heading);
        }
        if (generation === this.generation) this.fitColumns();
    }
    generation = 0;
    members = new Map();
    selectedRow = undefined;
    getCollectionViewState() {
        return { kind: 'table-sort-v1', sort: this.sort ? { ...this.sort } : null };
    }
    restoreCollectionViewState(state) {
        const sort = state?.kind === 'table-sort-v1' ? state.sort : null;
        const column = this.presentation?.columns.find(column => column.id === sort?.columnId && eligible(column));
        this.sort = column && ['ascending', 'descending'].includes(sort.direction)
            ? { columnId: column.id, direction: sort.direction } : this.defaultSort();
        this.applySort();
    }
    defaultSort() {
        if (this.presentation?.defaultRowOrder) return null;
        const column = this.presentation?.columns.find(column => column.id === this.presentation.defaultSortColumnId && eligible(column));
        return column ? { columnId: column.id, direction: 'ascending' } : null;
    }
    sortBy(columnId, direction) {
        const column = this.presentation.columns.find(column => column.id === columnId && eligible(column));
        if (!column) return;
        this.sort = { columnId, direction: direction ?? (this.sort?.columnId === columnId && this.sort.direction === 'ascending' ? 'descending' : 'ascending') };
        this.applySort();
    }
    applySort() {
        if (!this.table) return;
        const presentation = this.presentation;
        const column = presentation.columns.find(column => column.id === this.sort?.columnId);
        const indices = presentation.rowIds.map((_, index) => index);
        if (!column && presentation.defaultRowOrder) {
            const rank = new Map(presentation.defaultRowOrder.map((id, i) => [id, i]));
            indices.sort((a, b) => rank.get(presentation.rowIds[a]) - rank.get(presentation.rowIds[b]));
        }
        if (column) indices.sort((a, b) => compareValues(column.values[a], column.values[b], this.sort.direction) || a - b);
        const focused = this.contains(document.activeElement) ? document.activeElement : null;
        this.table.tBodies[0].append(...indices.map(index => this.rowElements.get(presentation.rowIds[index])));
        if (focused) focused.focus({ preventScroll: true });
        if (this.selectedRow === undefined && !focused?.matches('tr')) {
            [...this.table.tBodies[0].rows].forEach((row, index) => row.tabIndex = index === 0 ? 0 : -1);
        }
        for (const header of this.table.tHead.rows[0].cells) {
            const active = header.dataset.columnId === this.sort?.columnId;
            header.removeAttribute('aria-sort');
            if (active) header.setAttribute('aria-sort', this.sort.direction);
            for (const button of header.querySelectorAll('[data-sort-direction]')) {
                const selected = active && button.dataset.sortDirection === this.sort.direction;
                button.setAttribute('aria-pressed', String(selected));
                button.style.background = selected ? 'var(--dahn-action-hover-surface-background)' : 'transparent';
                button.style.fontWeight = selected ? 'bold' : 'normal';
            }
        }
        this.sortStatus.textContent = column ? `Sorted by ${column.displayName}, ${this.sort.direction}` : this.presentation.defaultRowOrder ? (this.presentation.defaultOrderLabel ?? 'Default order') : this.presentation.manualOrderUnavailable ? 'Manual order unavailable · supplied order' : 'Supplied order';
        this.fitColumns();
    }
    setProjection(presentation, properties) {
        if (!properties || !this.columnValueProvider) { this.setContext({ collectionPresentation: presentation }); return; }
        return this.setDescriptorProjection(presentation, properties);
    }
    async setDescriptorProjection(presentation, properties) {
        const generation = ++this.generation;
        const columnValues = await this.columnPresentations(presentation.columns, properties);
        if (generation !== this.generation) return;
        this.setContext({ collectionPresentation: presentation, columnValues });
        await this.bindColumnInformation();
    }
    setActivateRowHandler(handler) { this.activateProjectedRow = handler; }
    setInspectHolonHandler(handler) {
        this.inspectHolon = handler;
        if (handler === null) {
            this.members.clear(); ++this.generation;
            for (const control of this.querySelectorAll('[data-visualizer-information-control]')) control.remove();
        }
    }
    selectRow(row) {
        this.selectedRow = row.dataset.rowId;
        for (const candidate of this.table.tBodies[0].rows) {
            const selected = candidate === row;
            candidate.setAttribute('aria-selected', String(selected));
            candidate.tabIndex = selected ? 0 : -1;
            for (const cell of candidate.cells) {
                cell.style.background = selected ? 'var(--dahn-action-hover-surface-background)' : 'var(--dahn-collection-surface-background)';
                cell.style.color = selected ? 'var(--dahn-action-text-color)' : 'var(--dahn-collection-text-color)';
                cell.style.boxShadow = selected ? 'inset 0 -2px var(--dahn-action-text-color)' : '';
            }
        }
    }
    activateRow(row) {
        this.selectRow(row);
        if (this.isConnected) this.activateProjectedRow?.(row.dataset.rowId);
        const reference = this.members.get(row.dataset.rowId);
        if (reference !== undefined && this.isConnected) this.inspectHolon?.(reference);
    }
    // The selected renderer owns its generic projection, independently of the producer.
    async setCollection(collection, title, ordering = { isOrdered: false }) {
        const generation = ++this.generation;
        this.members.clear();
        this.selectedRow = undefined;
        this.observer?.disconnect();
        this.table = undefined;
        this.replaceChildren();
        // Read existing keys; construction rules do not govern collection presentation.
        const keys = new Map();
        for (const member of collection) {
            if (generation !== this.generation) return;
            keys.set(member, await member.key());
        }
        const keyed = [...keys.values()].some(key => key !== null);
        const members = new Map();
        const columns = [];
        const properties = new Map();
        for (const property of await collection.propertyDescriptors()) {
            if (await property.isArray()) continue;
            const id = await property.propertyName();
            properties.set(id, property);
            columns.push({ id, displayName: await property.displayName(), valueType: await property.valueKind(), values: [] });
        }
        // Descriptor classification anchors can expose no instance columns.
        // Keep their holon members identifiable through the public bound handle,
        // without treating the anchor as the members' describing meta-type.
        const identityOnly = columns.length === 0;
        if (identityOnly || (keyed && !columns.some(column => column.id === 'Key'))) {
            columns.unshift({ id: 'Key', displayName: 'Key', valueType: 'StringValue', values: [] });
            const property = await this.identityProperty?.();
            if (property) properties.set('Key', property);
        }
        const keyIndex = columns.findIndex(column => column.id === 'Key');
        if (keyIndex > 0) columns.unshift(...columns.splice(keyIndex, 1));
        const rowIds = [];
        for (const member of collection) {
            const rowId = crypto.randomUUID();
            rowIds.push(rowId);
            members.set(rowId, member);
            for (const column of columns) {
                if (column.id === 'Key') {
                    const key = keys.get(member);
                    // Keyless members (such as a HolonSpace) are labeled by their type; a
                    // versioned key requires a key and is an identity, not a label.
                    const value = key ?? (identityOnly ? await (await member.holonDescriptor()).displayName() : null);
                    column.values.push(value === null ? null : { StringValue: value });
                } else column.values.push(await member.propertyValue(column.id));
            }
        }
        if (generation !== this.generation) return;
        const columnValues = await this.columnPresentations(columns, properties);
        if (generation !== this.generation) return;
        this.setContext({ collectionPresentation: { kind: 'holon-property-map', displayName: title, rowIds, columns, defaultSortColumnId: keyed && !ordering.isOrdered ? 'Key' : undefined, manualOrderUnavailable: ordering.isOrdered }, columnValues, memberBindings: members });
        await this.bindColumnInformation();
    }
    getCollectionViewportHeight(count = 5) {
        const pixel = value => parseFloat(value) || 0;
        const rows = [...(this.table?.tBodies[0]?.rows ?? [])];
        const cell = rows.flatMap(row => [...row.cells]).find(cell => getComputedStyle(cell).display !== 'none');
        const style = getComputedStyle(cell ?? this);
        const line = pixel(style.lineHeight) || (pixel(style.fontSize) || 16) * 1.5;
        const nominal = line + pixel(style.paddingTop) + pixel(style.paddingBottom)
            + pixel(style.borderTopWidth) + pixel(style.borderBottomWidth);
        const measured = rows.slice(0, count).map(row => row.getBoundingClientRect().height || nominal);
        const rowHeight = measured.length ? Math.max(...measured) : nominal;
        const data = measured.reduce((sum, height) => sum + height, 0) + Math.max(0, count - measured.length) * rowHeight;
        const header = this.table?.tHead?.getBoundingClientRect().height || rowHeight;
        const controls = this.sortStatus?.offsetHeight || line;
        return Math.ceil(controls + header + data + pixel(getComputedStyle(this.table ?? this).borderTopWidth));
    }
    reportContentExtent() {
        const height = this.getCollectionViewportHeight(5);
        if (height === this.reportedHeight) return;
        this.reportedHeight = height;
        this.dispatchEvent(new CustomEvent('dahn-content-extent-changed', { bubbles: true }));
    }
    connectedCallback() {
        this.observer?.disconnect();
        this.observer = new ResizeObserver(() => { this.fitColumns(); this.reportContentExtent(); });
        this.observer.observe(this);
        if (this.table) this.observer.observe(this.table);
        this.fitColumns();
        this.reportContentExtent();
    }
    disconnectedCallback() { this.observer?.disconnect(); }
    fitColumns() {
        if (!this.table || !this.isConnected) return;
        this.moreHeader.remove();
        const cells = [...this.table.rows].map(row => [...row.cells]);
        cells.forEach(row => row.forEach(cell => cell.hidden = false));
        const widths = cells[0]?.map(cell => cell.offsetWidth) ?? [];
        const available = this.viewport.clientWidth;
        // Reserve header space for disclosure without negotiating a larger parent slot.
        const overflowing = widths.reduce((sum, width) => sum + width, 0) > available;
        this.more.hidden = !overflowing || this.expanded;
        let count = widths.length;
        if (overflowing && !this.expanded) {
            this.table.tHead.rows[0].append(this.moreHeader);
            const budget = Math.max(0, available - this.moreHeader.offsetWidth);
            let used = 0; count = 0;
            for (const width of widths) { if (used + width > budget) break; used += width; count++; }
            // Preserve a readable first column even when it alone exceeds the allocation.
            count = Math.max(1, count);
        }
        cells.forEach(row => row.forEach((cell, index) => cell.hidden = index >= count));
        this.more.hidden = this.expanded || count === widths.length;
        if (this.more.hidden) this.moreHeader.remove();
        this.viewport.style.overflowX = this.expanded ? 'auto' : 'hidden';
        if (!this.expanded && widths.length && count === 1) {
            cells.forEach(row => { if (row[0]) row[0].style.maxWidth = `${Math.max(0, available - this.moreHeader.offsetWidth)}px`; });
        } else cells.forEach(row => { if (row[0]) row[0].style.maxWidth = '32rem'; });
        this.reportContentExtent();
    }
    setContext(context) {
        const presentation = context.collectionPresentation;
        if (presentation === undefined) {
            throw new Error('Table Collection Visualizer requires a collection presentation.');
        }
        assertPresentation(presentation);
        this.activateProjectedRow = null;
        this.presentation = presentation;
        this.columnValues = context.columnValues ?? new Map();
        this.sort = this.defaultSort();
        ++this.generation;
        this.members = context.memberBindings ?? new Map();
        this.selectedRow = undefined;
        this.dataset['visualizerId'] = 'table-collection';
        this.dataset['collectionKind'] = presentation.kind;
        this.disconnectedCallback();
        this.expanded = false;
        Object.assign(this.style, { display: 'flex', flexDirection: 'column', flex: '1 1 0', minHeight: '0', minWidth: '0', maxWidth: '100%', overflow: 'hidden' });
        this.replaceChildren(this.render(presentation));
        this.applySort();
        if (this.isConnected) this.connectedCallback();
    }
    render(presentation) {
        const section = document.createElement('section');
        section.dataset['tableCollection'] = 'root';
        section.style.backgroundColor = 'var(--dahn-collection-surface-background)';
        section.style.color = 'var(--dahn-collection-text-color)';
        Object.assign(section.style, { display: 'flex', flexDirection: 'column', flex: '1 1 0', minHeight: '0', minWidth: '0' });
        const table = document.createElement('table');
        table.dataset['tableCollection'] = 'table';
        table.setAttribute('aria-label', presentation.displayName);
        table.setAttribute('role', 'grid');
        table.setAttribute('aria-multiselectable', 'false');
        table.style.borderCollapse = 'separate';
        table.style.borderSpacing = '0';
        table.style.borderTop = 'var(--dahn-table-cell-border-width) var(--dahn-table-cell-border-style) var(--dahn-table-cell-border-color)';
        table.style.borderLeft = table.style.borderTop;
        table.style.width = 'max-content';
        table.style.minWidth = '100%';
        this.table = table;
        const headerRow = document.createElement('tr');
        this.columnHeadings = new Map();
        for (const column of presentation.columns) {
            const header = document.createElement('th');
            header.scope = 'col';
            header.style.fontWeight = 'var(--dahn-table-header-font-weight)';
            header.dataset['columnId'] = column.id;
            this.columnHeadings.set(column.id, header);
            if (eligible(column)) {
                const control = document.createElement('button');
                control.type = 'button';
                control.textContent = column.displayName;
                control.setAttribute('aria-label', `Sort by ${column.displayName}`);
                Object.assign(control.style, { font: 'inherit', color: 'inherit', background: 'transparent', border: '0', padding: '0', cursor: 'pointer' });
                control.addEventListener('click', () => {
                    if (this.table === table) this.sortBy(column.id);
                });
                control.title = `Toggle ${column.displayName} sort direction`;
                control.dataset.sortToggle = '';
                header.append(control);
                for (const [direction, arrow] of [['ascending', '↑'], ['descending', '↓']]) {
                    const choice = document.createElement('button');
                    choice.type = 'button';
                    choice.textContent = arrow;
                    choice.dataset.sortDirection = direction;
                    choice.setAttribute('aria-label', `Sort ${column.displayName} ${direction}`);
                    choice.setAttribute('aria-pressed', 'false');
                    choice.title = `Sort ${column.displayName} ${direction}`;
                    Object.assign(choice.style, { font: 'inherit', fontSize: '0.75em', lineHeight: '1.2', color: 'inherit', background: 'transparent', border: '1px solid currentColor', borderRadius: '2px', marginLeft: '3px', padding: '0 3px', cursor: 'pointer' });
                    choice.addEventListener('click', () => {
                        if (this.table === table) this.sortBy(column.id, direction);
                    });
                    header.append(choice);
                }
            } else header.textContent = column.displayName;
            header.style.backgroundColor =
                'var(--dahn-table-header-surface-background)';
            header.style.borderBottom =
                'var(--dahn-table-cell-border-width) var(--dahn-table-cell-border-style) var(--dahn-table-cell-border-color)';
            header.style.borderRight = header.style.borderBottom;
            header.style.textAlign = 'left';
            header.style.color = 'var(--dahn-table-header-text-color)';
            header.style.padding = 'calc(var(--dahn-table-cell-padding) / 3) calc(var(--dahn-table-cell-padding) * 2 / 3)';
            header.style.whiteSpace = 'nowrap';
            header.style.maxWidth = '32rem';
            Object.assign(header.style, { position: 'sticky', top: '0', zIndex: '2' });
            if (column.id === presentation.columns[0]?.id) Object.assign(header.style, { left: '0', zIndex: '3' });
            headerRow.append(header);
        }
        const head = document.createElement('thead');
        head.append(headerRow);
        const body = document.createElement('tbody');
        this.rowElements = new Map();
        for (const [rowIndex, rowId] of presentation.rowIds.entries()) {
            const row = document.createElement('tr');
            row.dataset['rowId'] = rowId;
            row.tabIndex = rowIndex === 0 ? 0 : -1;
            row.setAttribute('aria-selected', 'false');
            // Old DOM rows must never operate on a replacement input.
            const current = () => this.table === table && row.parentElement === table.tBodies[0];
            row.addEventListener('click', event => {
                if (event.button !== 0 || !current()) return;
                this.selectRow(row); row.focus();
            });
            row.addEventListener('mousedown', event => {
                // Cancel native word/paragraph selection before it competes with activation.
                // The first press remains available for normal text dragging.
                if (event.button === 0 && event.detail > 1 && current()) event.preventDefault();
            });
            row.addEventListener('dblclick', event => {
                if (event.button === 0 && current()) this.activateRow(row);
            });
            row.addEventListener('keydown', event => {
                if (!current() || event.altKey || event.ctrlKey || event.metaKey) return;
                const rows = [...table.tBodies[0].rows];
                const index = rows.indexOf(row);
                const next = { ArrowDown: Math.min(index + 1, rows.length - 1), ArrowUp: Math.max(index - 1, 0), Home: 0, End: rows.length - 1 }[event.key];
                if (next !== undefined) {
                    event.preventDefault(); this.selectRow(rows[next]); rows[next].focus();
                    rows[next].scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
                } else if (event.key === ' ' || event.key === 'Enter') {
                    event.preventDefault();
                    if (event.key === ' ') this.selectRow(row);
                    else if (!event.repeat) this.activateRow(row);
                }
            });
            for (const column of presentation.columns) {
                const cell = document.createElement('td');
                cell.dataset['columnId'] = column.id;
                const valuePresentation = this.columnValues.get(column.id);
                if (valuePresentation) cell.append(valuePresentation.create(column.values[rowIndex], this.members.get(rowId), presentation.missingValueLabel ?? 'n/a'));
                else cell.textContent = column.values[rowIndex] === null ? (presentation.missingValueLabel ?? 'n/a') : formatStaticValue(column.values[rowIndex]);
                cell.title = cell.textContent;
                cell.style.borderBottom =
                    'var(--dahn-table-cell-border-width) var(--dahn-table-cell-border-style) var(--dahn-table-cell-border-color)';
                cell.style.borderRight = cell.style.borderBottom;
                cell.style.padding = 'calc(var(--dahn-table-cell-padding) / 3) calc(var(--dahn-table-cell-padding) * 2 / 3)';
                Object.assign(cell.style, { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis', maxWidth: '32rem' });
                if (column.id === presentation.columns[0]?.id) Object.assign(cell.style, { position: 'sticky', left: '0', zIndex: '1', background: 'var(--dahn-collection-surface-background)' });
                row.append(cell);
            }
            this.rowElements.set(rowId, row);
            body.append(row);
        }
        table.append(head, body);
        const viewport = document.createElement('div');
        viewport.dataset.tableCollection = 'viewport';
        Object.assign(viewport.style, { flex: '1 1 0', minHeight: '0', minWidth: '0', maxWidth: '100%', overflowX: 'hidden', overflowY: 'auto' });
        viewport.tabIndex = presentation.rowIds.length ? -1 : 0;
        viewport.setAttribute('aria-label', 'Collection columns');
        viewport.append(table);
        this.viewport = viewport;
        const more = document.createElement('button');
        more.type = 'button'; more.textContent = 'More columns ›';
        more.setAttribute('aria-label', 'More columns');
        more.title = 'Show additional columns; scroll horizontally to compare properties';
        more.dataset.tableCollection = 'more';
        Object.assign(more.style, { font: 'inherit', fontWeight: '600', color: 'var(--dahn-action-text-color)', background: 'var(--dahn-action-surface-background)', border: '1px solid currentColor', borderRadius: '3px', padding: '2px 6px', cursor: 'pointer', whiteSpace: 'nowrap' });
        const moreHeader = document.createElement('th');
        moreHeader.dataset.tableCollection = 'column-disclosure';
        moreHeader.setAttribute('aria-label', 'Additional columns');
        Object.assign(moreHeader.style, { position: 'sticky', top: '0', right: '0', zIndex: '4', width: '1px', textAlign: 'right', whiteSpace: 'nowrap', padding: '2px 4px', background: 'var(--dahn-table-header-surface-background)', color: 'var(--dahn-table-header-text-color)', borderBottom: table.style.borderTop, borderLeft: table.style.borderTop });
        moreHeader.append(more);
        this.moreHeader = moreHeader;
        more.setAttribute('aria-expanded', 'false');
        more.addEventListener('click', () => {
            this.expanded = true; more.setAttribute('aria-expanded', 'true');
            this.fitColumns(); viewport.focus();
        });
        this.more = more;
        const sortStatus = document.createElement('div');
        sortStatus.dataset.tableCollection = 'sort-status';
        sortStatus.setAttribute('role', 'status');
        Object.assign(sortStatus.style, { flexShrink: '0', overflowWrap: 'anywhere' });
        this.sortStatus = sortStatus;
        section.append(sortStatus, viewport);
        if (!presentation.rowIds.length) {
            const empty = document.createElement('p');
            empty.setAttribute('role', 'status'); empty.textContent = 'No items';
            section.append(empty);
        }
        return section;
    }
}
