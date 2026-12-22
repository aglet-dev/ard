(comment) @comment
; Without parentheses, the whole declaration belongs to its only part.
(type_declaration "type" . [(type_spec) (type_alias)] @inner) @outer
(const_declaration "const" . (const_spec) @inner) @outer
(var_declaration "var" . (var_spec) @inner) @outer

(function_declaration name: (_) @name) @symbol.function
(method_declaration receiver: (_) @receiver name: (_) @name) @symbol.method
(type_spec name: (_) @name
  type: (struct_type (field_declaration_list) @body)) @symbol.struct
(type_spec name: (_) @name type: (interface_type "{" @body)) @symbol.interface
; Not those of an interface without a name.
(type_spec type: (interface_type (method_elem name: (_) @name) @symbol.method))
(type_spec name: (_) @name) @symbol.type
(type_alias name: (_) @name) @symbol.type
(source_file (const_declaration (const_spec (identifier) @name) @symbol.const))
(source_file (var_declaration (var_spec (identifier) @name) @symbol.variable))
(source_file
  (var_declaration (var_spec_list (var_spec (identifier) @name) @symbol.variable)))
