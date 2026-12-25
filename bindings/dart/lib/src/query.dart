// Comparing makes a filter, so `==` stays what it is: use `equals`.

/// Which documents: `(field('likes') > 10) & field('state').equals('open')`.
class Filter {
  const Filter._(this.json);
  final Map<String, Object?> json;

  static Filter _of(Object? value) => value is Filter
      ? value
      : Filter._({
          'kind': 'literal',
          'value': switch (value) {
            // As they are in the results.
            DateTime() => DateTime.fromMillisecondsSinceEpoch(value.millisecondsSinceEpoch, isUtc: true).toIso8601String(),
            Enum() => value.name,
            _ => value,
          },
        });
  static Filter _operation(String op, List<Object?> args) =>
      Filter._({'kind': 'operation', 'op': op, 'args': [for (final a in args) _of(a).json]});

  /// The other side is a value, or a [field] as well.
  Filter equals(Object? other) => _operation('eq', [this, other]);
  Filter operator <(Object other) => _operation('lt', [this, other]);
  Filter operator <=(Object other) => _operation('lte', [this, other]);
  Filter operator >(Object other) => _operation('gt', [this, other]);
  Filter operator >=(Object other) => _operation('gte', [this, other]);
  Filter operator &(Filter other) => _operation('and', [this, other]);
  Filter operator |(Filter other) => _operation('or', [this, other]);

  /// Not.
  Filter operator ~() => _operation('not', [this]);

  /// Upper and lower case are the same.
  Filter contains(Object part) => _operation('contains', [this, part]);
  Filter startsWith(Object start) => _operation('startsWith', [this, start]);
  Filter endsWith(Object end) => _operation('endsWith', [this, end]);
  Filter isOneOf(Iterable<Object?> values) => _operation('or', [false, for (final v in values) equals(v)]);
  Filter get exists => _operation('exists', [this]);
  Filter get lowercase => _operation('lower', [this]);
}

/// Of the document, also inside of others: `address.city`.
Filter field(String path) => Filter._({'kind': 'field', 'path': path});

class Sort {
  const Sort.ascending(String this.field) : _direction = 'ascending';
  const Sort.descending(String this.field) : _direction = 'descending';
  const Sort._relevance() : field = null, _direction = 'descending';

  /// The best first, for a query with `text`.
  static const relevance = Sort._relevance();
  final String? field;
  final String _direction;
  Map<String, Object?> toJson() => {if (field == null) 'special': 'textScore' else 'field': field, 'direction': _direction};
}
