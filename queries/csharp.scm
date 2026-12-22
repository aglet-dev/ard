[(comment) (documentation_comment)] @comment
(attribute_list) @annotation

(namespace_declaration name: (_) @name) @symbol.namespace
(file_scoped_namespace_declaration name: (_) @name ";" @body) @symbol.namespace
(class_declaration name: (_) @name) @symbol.class
(struct_declaration name: (_) @name) @symbol.struct
(interface_declaration name: (_) @name) @symbol.interface
(enum_declaration name: (_) @name) @symbol.enum
(record_declaration name: (_) @name) @symbol.record
(delegate_declaration name: (_) @name) @symbol.delegate
(method_declaration name: (_) @name) @symbol.method
(local_function_statement name: (_) @name) @symbol.function
(constructor_declaration name: (_) @name) @symbol.constructor
(destructor_declaration name: (_) @name) @symbol.destructor
(property_declaration name: (_) @name accessors: (_)? @body) @symbol.property
(indexer_declaration accessors: (_)? @body) @symbol.indexer
(event_declaration name: (_) @name accessors: (_)? @body) @symbol.event
(event_field_declaration
  (variable_declaration (variable_declarator name: (_) @name))) @symbol.event
(operator_declaration) @symbol.operator
(conversion_operator_declaration) @symbol.operator
; Listed if it is const, or static and readonly.
(field_declaration
  (variable_declaration (variable_declarator name: (_) @name))) @symbol.fixed_field
